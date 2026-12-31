//! X11 backend: a window with an alpha channel that the window manager does not manage, because
//! managed windows cannot stay above a fullscreen video player. KWin is asked to blur behind it;
//! other window managers have no such request, so there the bar starts out opaque.

use super::{
    paint::{self, Canvas, Menu},
    Error,
};
use crate::bar::{self, Blur, Command, Rect, Settings, Zone};
use std::time::{Duration, Instant};
use x11rb::{
    atom_manager,
    connection::{Connection, RequestConnection},
    protocol::{randr::ConnectionExt as _, xproto::*, Event},
    resource_manager::new_from_default,
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    CURRENT_TIME,
};

atom_manager! {
    Atoms: AtomsCookie {
        UTF8_STRING, _NET_WM_NAME, _KDE_NET_WM_BLUR_BEHIND_REGION,
    }
}

struct App {
    conn: RustConnection,
    atoms: Atoms,
    root: Window,
    win: Window,
    menu_win: Window,
    gc: Gcontext,
    cursors: [Cursor; 6],
    screen: Rect,
    /// The primary monitor.
    home: Rect,
    /// How often the bar was raised since the given time.
    raises: (Instant, u32),
    scale: i32,
    rect: Rect,
    tint: Option<i32>,
    blurred: bool,
    composited: bool,
    hover: bool,
    lit: bool,
    closing: bool,
    drag: Option<(Zone, (i32, i32), Rect)>,
    menu: Option<Menu>,
    quit: bool,
}

pub fn run() -> Result<(), Error> {
    let (conn, screen_num) = RustConnection::connect(None)?;
    let atoms = Atoms::new(&conn)?.reply()?;
    let s = conn.setup().roots[screen_num].clone();
    let (root, screen) = (s.root, Rect { x: 0, y: 0, w: s.width_in_pixels.into(), h: s.height_in_pixels.into() });

    // KWin lists the blur property on the root window while its blur effect is active.
    let blurred = conn.list_properties(root)?.reply()?.atoms.contains(&atoms._KDE_NET_WM_BLUR_BEHIND_REGION);
    let manager = conn.intern_atom(false, format!("_NET_WM_CM_S{screen_num}").as_bytes())?.reply()?.atom;
    let composited = conn.get_selection_owner(manager)?.reply()?.owner != x11rb::NONE;
    let dpi: f32 = new_from_default(&conn)?.get_value("Xft.dpi", "").ok().flatten().unwrap_or(96.0);

    let visual = s
        .allowed_depths
        .iter()
        .filter(|d| d.depth == 32)
        .flat_map(|d| &d.visuals)
        .find(|v| v.class == VisualClass::TRUE_COLOR)
        .ok_or("this X server has no 32-bit visual")?
        .visual_id;
    let colormap = conn.generate_id()?;
    conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual)?;

    let monitors = conn.randr_get_monitors(root, true).ok().and_then(|c| c.reply().ok()).map_or(Vec::new(), |r| r.monitors);
    let home = monitors.iter().find(|m| m.primary).or(monitors.first()).map_or(screen, |m| Rect {
        x: m.x.into(),
        y: m.y.into(),
        w: m.width.into(),
        h: m.height.into(),
    });

    let settings = Settings::load();
    let rect = settings.rect.map_or(Rect::default_in(home), |r| r.fit(screen));
    let events = EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION
        | EventMask::ENTER_WINDOW
        | EventMask::LEAVE_WINDOW;
    let aux = CreateWindowAux::new().background_pixel(0).border_pixel(0).colormap(colormap).event_mask(events).override_redirect(1);
    let (win, menu_win, gc) = (conn.generate_id()?, conn.generate_id()?, conn.generate_id()?);
    conn.create_window(
        32,
        win,
        root,
        rect.x as i16,
        rect.y as i16,
        rect.w as u16,
        rect.h as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        visual,
        &aux,
    )?;
    conn.create_window(32, menu_win, root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, visual, &aux)?;
    conn.create_gc(gc, win, &CreateGCAux::new())?;

    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, bar::TITLE.as_bytes())?;
    conn.change_property8(PropMode::REPLACE, win, atoms._NET_WM_NAME, atoms.UTF8_STRING, bar::TITLE.as_bytes())?;
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"subtitle-hider\0SubtitleHider\0")?;
    // Reports windows being opened and restacked, so that the bar can go back on top.
    conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY))?;

    let mut app = App {
        cursors: cursors(&conn)?,
        conn,
        atoms,
        root,
        win,
        menu_win,
        gc,
        screen,
        home,
        raises: (Instant::now(), 0),
        scale: (dpi / 96.0).round().max(1.0) as i32,
        rect,
        tint: settings.tint,
        blurred,
        composited,
        hover: false,
        lit: false,
        closing: false,
        drag: None,
        menu: None,
        quit: false,
    };
    app.set_blur_region()?;
    app.conn.map_window(win)?;
    app.conn.flush()?;
    while !app.quit {
        let event = app.conn.wait_for_event()?;
        app.handle(event)?;
        app.conn.flush()?;
    }
    app.save();
    Ok(())
}

/// Shapes from the standard X cursor font: move, NW-SE, NE-SW, horizontal, vertical, arrow.
fn cursors(conn: &RustConnection) -> Result<[Cursor; 6], Error> {
    let font = conn.generate_id()?;
    conn.open_font(font, b"cursor")?;
    let mut out = [0; 6];
    for (slot, glyph) in out.iter_mut().zip([52, 14, 12, 108, 116, 68]) {
        *slot = conn.generate_id()?;
        conn.create_glyph_cursor(*slot, font, font, glyph, glyph + 1, 0, 0, 0, 65535, 65535, 65535)?;
    }
    conn.close_font(font)?;
    Ok(out)
}

impl App {
    fn save(&self) {
        Settings { rect: Some(self.rect), blur: None, tint: self.tint, output: None }.save();
    }

    fn tint(&self) -> i32 {
        // Without a compositing manager, transparency would show as black or garbage anyway.
        if self.composited {
            self.tint.unwrap_or(super::default_tint(self.blurred))
        } else {
            100
        }
    }

    fn set_blur_region(&self) -> Result<(), Error> {
        let region: Vec<u32> = bar::rounded_region(self.rect.w, self.rect.h, bar::RADIUS * self.scale)
            .iter()
            .flat_map(|r| [r.x as u32, r.y as u32, r.w as u32, r.h as u32])
            .collect();
        self.conn.change_property32(PropMode::REPLACE, self.win, self.atoms._KDE_NET_WM_BLUR_BEHIND_REGION, AtomEnum::CARDINAL, &region)?;
        Ok(())
    }

    fn put(&self, win: Window, c: &Canvas) -> Result<(), Error> {
        // One request can only be so long, so send the image in strips.
        let strip = ((self.conn.maximum_request_bytes().min(1 << 20) - 64) / (c.w as usize * 4)).max(1);
        for (i, rows) in c.px.chunks(strip * c.w as usize).enumerate() {
            let data: Vec<u8> = rows.iter().flat_map(|p| p.to_ne_bytes()).collect();
            let height = (rows.len() / c.w as usize) as u16;
            self.conn.put_image(ImageFormat::Z_PIXMAP, win, self.gc, c.w as u16, height, 0, (i * strip) as i16, 0, 32, &data)?;
        }
        Ok(())
    }

    fn draw(&self) -> Result<(), Error> {
        // The window is measured in physical pixels, the painter in logical ones.
        let s = self.scale;
        let c =
            paint::bar((self.rect.w + s - 1) / s, (self.rect.h + s - 1) / s, s, self.tint(), self.hover || self.drag.is_some(), self.lit);
        self.put(self.win, &c)
    }

    fn draw_menu(&self) -> Result<(), Error> {
        self.menu.as_ref().map_or(Ok(()), |m| self.put(self.menu_win, &m.paint(self.scale)))
    }

    fn over_close(&self, x: i32, y: i32) -> bool {
        let s = self.scale;
        bar::on_close(self.rect.w / s, self.rect.h / s, x / s, y / s)
    }

    fn zone(&self, x: i32, y: i32) -> Zone {
        Zone::at(self.rect.w, self.rect.h, x, y, bar::GRIP * self.scale)
    }

    fn handle(&mut self, event: Event) -> Result<(), Error> {
        match event {
            Event::Expose(e) if e.count == 0 => {
                if e.window == self.win {
                    self.draw()?;
                } else {
                    self.draw_menu()?;
                }
            }
            Event::ConfigureNotify(e) if e.window == self.win => {
                let new = Rect { x: e.x.into(), y: e.y.into(), w: e.width.into(), h: e.height.into() };
                let resized = (new.w, new.h) != (self.rect.w, self.rect.h);
                self.rect = new;
                if resized {
                    self.set_blur_region()?;
                    self.draw()?;
                }
            }
            Event::EnterNotify(e) if e.event == self.win => {
                self.hover = true;
                self.draw()?;
            }
            Event::LeaveNotify(e) if e.event == self.win && e.mode != NotifyMode::GRAB => {
                (self.hover, self.lit) = (false, false);
                self.draw()?;
            }
            Event::MotionNotify(e) => self.motion(&e)?,
            Event::ButtonPress(e) => self.press(&e)?,
            Event::ButtonRelease(e) if e.detail == 1 => {
                if std::mem::take(&mut self.closing) && self.over_close(e.event_x.into(), e.event_y.into()) {
                    self.quit = true;
                }
                if self.drag.take().is_some() {
                    self.draw()?;
                    self.save();
                }
            }
            Event::MapNotify(e) if e.window != self.win && e.window != self.menu_win => self.raise()?,
            Event::ConfigureNotify(e) if e.window != self.win && e.window != self.menu_win => self.raise()?,
            _ => {}
        }
        Ok(())
    }

    /// Puts the bar back on top, unless it is there already.
    fn raise(&mut self) -> Result<(), Error> {
        let stack = self.conn.query_tree(self.root)?.reply()?.children;
        // Unmapped windows don't matter, but finding out which are would take a request each.
        if self.menu.is_some() || stack.last() == Some(&self.win) {
            return Ok(());
        }
        // Another program may insist on being on top as well; don't fight it forever.
        if self.raises.0.elapsed() > Duration::from_secs(1) {
            self.raises = (Instant::now(), 0);
        }
        self.raises.1 += 1;
        if self.raises.1 <= 20 {
            self.conn.configure_window(self.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
        }
        Ok(())
    }

    fn motion(&mut self, e: &MotionNotifyEvent) -> Result<(), Error> {
        let (x, y) = (e.event_x.into(), e.event_y.into());
        if let Some((zone, from, start)) = self.drag {
            let s = self.scale;
            let r = zone.drag(start, i32::from(e.root_x) - from.0, i32::from(e.root_y) - from.1, bar::MIN_W * s, bar::MIN_H * s);
            let aux = ConfigureWindowAux::new().x(r.x).y(r.y).width(r.w as u32).height(r.h as u32);
            self.conn.configure_window(self.win, &aux)?;
        } else if let Some(menu) = &mut self.menu {
            let row = if e.event == self.menu_win { menu.row_at(x / self.scale, y / self.scale) } else { None };
            if row != menu.hovered {
                menu.hovered = row;
                self.draw_menu()?;
            }
        } else if e.event == self.win {
            let lit = self.over_close(x, y);
            if lit != self.lit {
                self.lit = lit;
                self.draw()?;
            }
            let shape = match self.zone(x, y) {
                _ if lit => 5,
                Zone { left: true, top: true, .. } | Zone { right: true, bottom: true, .. } => 1,
                Zone { right: true, top: true, .. } | Zone { left: true, bottom: true, .. } => 2,
                Zone { left: true, .. } | Zone { right: true, .. } => 3,
                Zone { top: true, .. } | Zone { bottom: true, .. } => 4,
                _ => 0,
            };
            self.conn.change_window_attributes(self.win, &ChangeWindowAttributesAux::new().cursor(self.cursors[shape]))?;
        }
        Ok(())
    }

    fn press(&mut self, e: &ButtonPressEvent) -> Result<(), Error> {
        let (x, y) = (e.event_x.into(), e.event_y.into());
        if let Some(menu) = &self.menu {
            // The menu grabs the pointer, so clicks anywhere on the screen arrive here.
            let row = if e.event == self.menu_win { menu.row_at(x / self.scale, y / self.scale) } else { None };
            match row.and_then(|i| menu.rows[i].1) {
                Some(command) if e.detail == 1 => self.command(command)?,
                _ if x >= 0 && y >= 0 && x < menu.w * self.scale && y < menu.h * self.scale && e.event == self.menu_win => {}
                _ => self.close_menu()?,
            }
            return Ok(());
        }
        match e.detail {
            1 if self.over_close(x, y) => self.closing = true,
            1 => self.drag = Some((self.zone(x, y), (e.root_x.into(), e.root_y.into()), self.rect)),
            3 => self.open_menu(e)?,
            4 => self.set_tint(self.tint() + bar::STEP)?,
            5 => self.set_tint(self.tint() - bar::STEP)?,
            _ => {}
        }
        Ok(())
    }

    fn set_tint(&mut self, tint: i32) -> Result<(), Error> {
        self.tint = Some(tint.clamp(0, 100));
        self.save();
        self.draw()
    }

    fn command(&mut self, command: Command) -> Result<(), Error> {
        match command {
            Command::TintUp => self.set_tint(self.tint() + bar::STEP)?,
            Command::TintDown => self.set_tint(self.tint() - bar::STEP)?,
            Command::Reset => {
                self.tint = None;
                let r = Rect::default_in(self.home);
                let aux = ConfigureWindowAux::new().x(r.x).y(r.y).width(r.w as u32).height(r.h as u32);
                self.conn.configure_window(self.win, &aux)?;
                self.draw()?;
            }
            Command::Quit => self.quit = true,
            Command::BlurUp | Command::BlurDown | Command::NextMonitor | Command::WindowMenu => {}
        }
        // Keep the menu open so that a step can be repeated, showing the new value.
        let rows = self.menu_rows();
        if let Some(menu) = &mut self.menu {
            *menu = Menu { hovered: menu.hovered, w: menu.w, ..Menu::new(rows) };
        }
        self.draw_menu()
    }

    fn menu_rows(&self) -> Vec<(String, Option<Command>)> {
        bar::menu(if self.blurred { Blur::Fixed } else { Blur::Unavailable }, self.tint(), 1, false)
    }

    fn open_menu(&mut self, e: &ButtonPressEvent) -> Result<(), Error> {
        let menu = Menu::new(self.menu_rows());
        let (w, h) = (menu.w * self.scale, menu.h * self.scale);
        let at = Rect { x: e.root_x.into(), y: i32::from(e.root_y) - h, w, h }.fit(self.screen);
        let aux = ConfigureWindowAux::new().x(at.x).y(at.y).width(w as u32).height(h as u32).stack_mode(StackMode::ABOVE);
        self.conn.configure_window(self.menu_win, &aux)?;
        self.conn.map_window(self.menu_win)?;
        let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        self.conn.grab_pointer(false, self.menu_win, mask, GrabMode::ASYNC, GrabMode::ASYNC, x11rb::NONE, self.cursors[5], CURRENT_TIME)?;
        self.menu = Some(menu);
        self.draw_menu()
    }

    fn close_menu(&mut self) -> Result<(), Error> {
        self.menu = None;
        self.conn.ungrab_pointer(CURRENT_TIME)?;
        self.conn.unmap_window(self.menu_win)?;
        self.raise()
    }
}
