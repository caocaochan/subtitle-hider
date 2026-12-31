//! Platform-independent state: bar geometry, dragging, settings and menu contents.

use std::{fs, io, path::PathBuf};

pub const TITLE: &str = "Subtitle Hider";
pub const STEP: i32 = 5;
/// Held while scrolling to change the tint. On a Mac, Ctrl+scroll zooms the screen.
const MODIFIER: &str = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
/// Width of the resize zone along each edge, in logical pixels.
pub const GRIP: i32 = 8;
pub const MIN_W: i32 = 80;
pub const MIN_H: i32 = 24;
/// Corner radius of the bar, in logical pixels.
pub const RADIUS: i32 = 8;
/// The close button is a square this big, and its cross is inset from the square's edges.
pub const CLOSE_SIZE: i32 = 20;
pub const CLOSE_INSET: i32 = 6;
/// Opacity of the close button normally, and with the pointer on it.
pub const CLOSE_FAINT: f32 = 0.25;
pub const CLOSE_LIT: f32 = 1.0;

/// Top-left corner of the close button in a bar of logical size (w, h): top right, or
/// vertically centred if the bar is thin.
pub fn close_pos(w: i32, h: i32) -> (i32, i32) {
    (w - CLOSE_SIZE - GRIP, GRIP.min((h - CLOSE_SIZE) / 2))
}

pub fn on_close(w: i32, h: i32, x: i32, y: i32) -> bool {
    let (cx, cy) = close_pos(w, h);
    (cx..cx + CLOSE_SIZE).contains(&x) && (cy..cy + CLOSE_SIZE).contains(&y)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// Where the bar goes on first run: centred, over the usual subtitle position.
    pub fn default_in(screen: Rect) -> Rect {
        let (w, h) = (screen.w * 6 / 10, screen.h * 11 / 100);
        Rect { x: screen.x + (screen.w - w) / 2, y: screen.y + screen.h * 82 / 100, w, h }
    }

    /// Shrinks and moves the rectangle so that all of it is inside `screen`.
    pub fn fit(self, screen: Rect) -> Rect {
        let (w, h) = (self.w.clamp(1, screen.w.max(1)), self.h.clamp(1, screen.h.max(1)));
        Rect { x: self.x.clamp(screen.x, screen.x + screen.w - w), y: self.y.clamp(screen.y, screen.y + screen.h - h), w, h }
    }
}

impl Rect {
    /// Cuts off whatever is outside `screen`.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn clip(self, screen: Rect) -> Rect {
        let (x, y) = (self.x.max(screen.x), self.y.max(screen.y));
        let (right, bottom) = ((self.x + self.w).min(screen.x + screen.w), (self.y + self.h).min(screen.y + screen.h));
        Rect { x, y, w: (right - x).max(1), h: (bottom - y).max(1) }
    }
}

/// A rounded (w, h) rectangle as a list of plain ones, for APIs that only take those.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn rounded_region(w: i32, h: i32, radius: i32) -> Vec<Rect> {
    let r = radius.min(w / 2).min(h / 2);
    let mut rows = vec![Rect { x: 0, y: r, w, h: h - 2 * r }];
    for y in 0..r {
        let up = (r - y) as f32 - 0.5;
        let inset = r - ((r * r) as f32 - up * up).sqrt().round() as i32;
        rows.push(Rect { x: inset, y, w: w - 2 * inset, h: 1 });
        rows.push(Rect { x: inset, y: h - 1 - y, w: w - 2 * inset, h: 1 });
    }
    rows
}

/// Which edges a drag moves. No edges means the whole bar moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Zone {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Zone {
    /// Zone under a point given relative to the bar's top-left corner.
    pub fn at(w: i32, h: i32, x: i32, y: i32, grip: i32) -> Zone {
        // Leave at least a third of a thin bar for moving it.
        let (gx, gy) = (grip.min(w / 3), grip.min(h / 3));
        Zone { left: x < gx, right: x >= w - gx, top: y < gy, bottom: y >= h - gy }
    }

    pub fn is_move(self) -> bool {
        self == Zone::default()
    }

    /// The bar after dragging this zone by (dx, dy) from `start`.
    pub fn drag(self, start: Rect, dx: i32, dy: i32, min_w: i32, min_h: i32) -> Rect {
        if self.is_move() {
            return Rect { x: start.x + dx, y: start.y + dy, ..start };
        }
        let mut r = start;
        if self.left {
            r.w = (start.w - dx).max(min_w);
            r.x = start.x + start.w - r.w;
        } else if self.right {
            r.w = (start.w + dx).max(min_w);
        }
        if self.top {
            r.h = (start.h - dy).max(min_h);
            r.y = start.y + start.h - r.h;
        } else if self.bottom {
            r.h = (start.h + dy).max(min_h);
        }
        r
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub rect: Option<Rect>,
    /// Blur strength in percent.
    pub blur: Option<i32>,
    /// Opacity of the black tint in percent.
    pub tint: Option<i32>,
    /// Monitor name. Only used on Wayland, where positions are relative to a monitor.
    pub output: Option<String>,
}

impl Settings {
    pub fn load() -> Settings {
        path().and_then(|p| fs::read_to_string(p).ok()).map(|s| Settings::parse(&s)).unwrap_or_default()
    }

    /// Failing to save must not interrupt the user, so it is only logged.
    pub fn save(&self) {
        let write = || -> io::Result<()> {
            let Some(path) = path() else { return Ok(()) };
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(path, self.to_text())
        };
        if let Err(e) = write() {
            eprintln!("subtitle-hider: could not save settings: {e}");
        }
    }

    fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let value = value.trim();
            let percent = || value.parse::<i32>().ok().map(|v| v.clamp(0, 100));
            match key.trim() {
                "blur" => s.blur = percent(),
                "tint" => s.tint = percent(),
                "output" if !value.is_empty() => s.output = Some(value.to_string()),
                "rect" => {
                    let n: Vec<i32> = value.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                    if let [x, y, w, h] = n[..] {
                        if w > 0 && h > 0 {
                            s.rect = Some(Rect { x, y, w, h });
                        }
                    }
                }
                _ => {}
            }
        }
        s
    }

    fn to_text(&self) -> String {
        let mut t = String::new();
        if let Some(r) = self.rect {
            t += &format!("rect={},{},{},{}\n", r.x, r.y, r.w, r.h);
        }
        if let Some(v) = self.blur {
            t += &format!("blur={v}\n");
        }
        if let Some(v) = self.tint {
            t += &format!("tint={v}\n");
        }
        if let Some(v) = &self.output {
            t += &format!("output={v}\n");
        }
        t
    }
}

fn path() -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("SUBTITLE_HIDER_CONFIG_DIR") {
        return Some(dir.join("settings.txt"));
    }
    #[cfg(windows)]
    let dir = var("APPDATA").map(|d| d.join("SubtitleHider"));
    #[cfg(target_os = "macos")]
    let dir = var("HOME").map(|d| d.join("Library/Application Support/SubtitleHider"));
    #[cfg(target_os = "linux")]
    let dir = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|d| d.join(".config"))).map(|d| d.join("subtitle-hider"));
    dir.map(|d| d.join("settings.txt"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    BlurUp,
    BlurDown,
    TintUp,
    TintDown,
    Reset,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    NextMonitor,
    /// Opens the desktop's own window menu, for desktops where only the user can pin a window.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    WindowMenu,
    Quit,
}

/// What the current desktop lets us do about blur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // no platform uses all of these
pub enum Blur {
    Adjustable(i32),
    /// The desktop blurs, at a strength only it controls.
    Fixed,
    Unavailable,
}

/// Menu rows, top to bottom. Rows without a command are captions.
pub fn menu(blur: Blur, tint: i32, monitors: usize, pin: bool) -> Vec<(String, Option<Command>)> {
    let mut m = Vec::new();
    match blur {
        Blur::Adjustable(v) => {
            m.push((format!("Blur: {v}%  (scroll)"), None));
            m.push(("Stronger blur".into(), Some(Command::BlurUp)));
            m.push(("Weaker blur".into(), Some(Command::BlurDown)));
            m.push((format!("Tint: {tint}%  ({MODIFIER}+scroll)"), None));
        }
        Blur::Fixed => {
            m.push(("Blur: set by your desktop".into(), None));
            m.push((format!("Tint: {tint}%  (scroll)"), None));
        }
        Blur::Unavailable => {
            m.push(("Blur: not available here".into(), None));
            m.push((format!("Tint: {tint}%  (scroll)"), None));
        }
    }
    m.push(("Darker tint".into(), Some(Command::TintUp)));
    m.push(("Lighter tint".into(), Some(Command::TintDown)));
    if pin {
        m.push(("Keep on top\u{2026}".into(), Some(Command::WindowMenu)));
    }
    if monitors > 1 {
        m.push(("Move to next monitor".into(), Some(Command::NextMonitor)));
    }
    m.push(("Reset".into(), Some(Command::Reset)));
    m.push(("Quit".into(), Some(Command::Quit)));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rect = Rect { x: 100, y: 200, w: 300, h: 60 };

    #[test]
    fn zones() {
        assert!(Zone::at(300, 60, 150, 30, 8).is_move());
        assert_eq!(Zone::at(300, 60, 0, 0, 8), Zone { left: true, top: true, ..Default::default() });
        assert_eq!(Zone::at(300, 60, 299, 59, 8), Zone { right: true, bottom: true, ..Default::default() });
        // A very thin bar can still be moved.
        assert!(Zone::at(300, 9, 150, 4, 8).is_move());
    }

    #[test]
    fn close_button() {
        // Inside the bar and clear of the resize edges, except on the thinnest bars.
        assert!(on_close(300, 60, 275, 15));
        assert!(!on_close(300, 60, 150, 30));
        assert!(!on_close(300, 60, 299, 0));
        assert!(on_close(MIN_W, MIN_H, MIN_W - GRIP - 1, MIN_H / 2));
        assert_eq!(close_pos(MIN_W, MIN_H).1, 2);
    }

    #[test]
    fn region() {
        let area = |v: &[Rect]| v.iter().map(|r| r.w * r.h).sum::<i32>();
        assert_eq!(rounded_region(100, 40, 0), [Rect { x: 0, y: 0, w: 100, h: 40 }]);
        let missing = 100 * 40 - area(&rounded_region(100, 40, 8));
        assert!((45..=60).contains(&missing), "{missing}"); // exactly (4 - pi) * 8 * 8 = 55, before rounding
    }

    #[test]
    fn dragging() {
        let left = Zone { left: true, ..Default::default() };
        let corner = Zone { right: true, bottom: true, ..Default::default() };
        assert_eq!(Zone::default().drag(R, 5, -5, 80, 24), Rect { x: 105, y: 195, ..R });
        assert_eq!(left.drag(R, 50, 9, 80, 24), Rect { x: 150, w: 250, ..R });
        assert_eq!(corner.drag(R, 10, 20, 80, 24), Rect { w: 310, h: 80, ..R });
        // At the minimum size the opposite edge stays where it is.
        assert_eq!(left.drag(R, 1000, 0, 80, 24), Rect { x: 320, w: 80, ..R });
    }

    #[test]
    fn fitting() {
        let screen = Rect { x: -1920, y: 0, w: 1920, h: 1080 };
        assert_eq!(R.fit(screen), Rect { x: -300, y: 200, w: 300, h: 60 });
        assert_eq!(Rect { w: 5000, h: 5000, ..R }.fit(screen), screen);
        let d = Rect::default_in(screen);
        assert_eq!(d.fit(screen), d);
    }

    #[test]
    fn settings_round_trip() {
        let s = Settings { rect: Some(Rect { x: -5, ..R }), blur: Some(40), tint: Some(0), output: Some("DP-1".into()) };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(Settings::parse("junk\nrect=1,2,3\nblur=x\ntint=900\n"), Settings { tint: Some(100), ..Default::default() });
        assert_eq!(Settings::parse("rect=1,2,0,-4"), Settings::default());
    }
}
