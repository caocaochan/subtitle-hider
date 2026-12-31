//! Software drawing of the bar and its menu, in premultiplied ARGB.

use crate::bar::{self, Command};
use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};

const ROW: i32 = 26;
const PAD: i32 = 6;
const TEXT: f32 = 15.0;

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Canvas {
        Canvas { w, h, px: vec![0; (w * h) as usize] }
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.px.iter().flat_map(|p| p.to_ne_bytes()).collect()
    }

    /// Draws a grey level over the pixel.
    fn blend(&mut self, x: i32, y: i32, grey: u8, alpha: f32) {
        if alpha <= 0.0 || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let p = &mut self.px[(y * self.w + x) as usize];
        let old = p.to_be_bytes().map(f32::from);
        let a = alpha.min(1.0);
        let src = [255.0, grey as f32, grey as f32, grey as f32];
        *p = u32::from_be_bytes(std::array::from_fn(|i| (src[i] * a + old[i] * (1.0 - a)).round() as u8));
    }

    /// Scales the pixel towards transparent.
    fn fade(&mut self, x: i32, y: i32, keep: f32) {
        let p = &mut self.px[(y * self.w + x) as usize];
        *p = u32::from_be_bytes(p.to_be_bytes().map(|c| (c as f32 * keep).round() as u8));
    }

    /// Calls `f` with the signed distance from each pixel near the border to a rounded
    /// rectangle filling the canvas. Pixels further inside are skipped.
    fn border(&mut self, radius: f32, width: i32, mut f: impl FnMut(&mut Canvas, i32, i32, f32)) {
        let band = radius.ceil() as i32 + width + 1;
        let (hw, hh) = (self.w as f32 / 2.0, self.h as f32 / 2.0);
        for y in 0..self.h {
            let edge_row = y < band || y >= self.h - band;
            let mut x = 0;
            while x < self.w {
                if !edge_row && x == band && self.w > 2 * band {
                    x = self.w - band;
                }
                let qx = (x as f32 + 0.5 - hw).abs() - hw + radius;
                let qy = (y as f32 + 0.5 - hh).abs() - hh + radius;
                f(self, x, y, qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius);
                x += 1;
            }
        }
    }

    fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, grey: u8, alpha: f32) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let pad = width + 1.0;
        for y in (a.1.min(b.1) - pad) as i32..=(a.1.max(b.1) + pad) as i32 {
            for x in (a.0.min(b.0) - pad) as i32..=(a.0.max(b.0) + pad) as i32 {
                let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                let t = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                let d = (px - t * dx).hypot(py - t * dy) - width / 2.0;
                self.blend(x, y, grey, alpha * coverage(d));
            }
        }
    }
}

fn coverage(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

/// The bar at `scale` pixels per logical pixel: tint, outline while hovering, close button.
pub fn bar(w: i32, h: i32, scale: i32, tint: i32, hover: bool, close_lit: bool) -> Canvas {
    let mut c = Canvas::new(w * scale, h * scale);
    let s = scale as f32;
    c.px.fill(((tint * 255 / 100) as u32) << 24);

    let (cx, cy) = bar::close_pos(w, h);
    let (x, y) = ((cx + bar::CLOSE_INSET) as f32 * s, (cy + bar::CLOSE_INSET) as f32 * s);
    let len = (bar::CLOSE_SIZE - 2 * bar::CLOSE_INSET) as f32 * s;
    let opacity = if close_lit { bar::CLOSE_LIT } else { bar::CLOSE_FAINT };
    // White on a wider dark cross, so that it shows on any background.
    for (width, grey, alpha) in [(3.5, 0, 0.8), (1.5, 255, 1.0)] {
        c.line((x, y), (x + len, y + len), width * s, grey, alpha * opacity);
        c.line((x, y + len), (x + len, y), width * s, grey, alpha * opacity);
    }

    c.border(bar::RADIUS as f32 * s, scale, |c, x, y, d| {
        if hover {
            c.blend(x, y, 255, 0.63 * coverage(-d - s));
        }
        c.fade(x, y, coverage(d));
    });
    c
}

pub struct Menu {
    pub rows: Vec<(String, Option<Command>)>,
    pub hovered: Option<usize>,
    pub w: i32,
    pub h: i32,
}

impl Menu {
    pub fn new(rows: Vec<(String, Option<Command>)>) -> Menu {
        let widest = rows.iter().map(|(t, _)| text_width(t, TEXT)).fold(0.0, f32::max);
        Menu { w: widest.ceil() as i32 + 2 * (PAD + 12), h: rows.len() as i32 * ROW + 2 * PAD, rows, hovered: None }
    }

    /// The clickable row at a logical position.
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || x >= self.w || y < PAD {
            return None;
        }
        let i = ((y - PAD) / ROW) as usize;
        self.rows.get(i)?.1.map(|_| i)
    }

    pub fn paint(&self, scale: i32) -> Canvas {
        let mut c = Canvas::new(self.w * scale, self.h * scale);
        let s = scale as f32;
        c.px.fill(0xff26_2626);
        for (i, (label, command)) in self.rows.iter().enumerate() {
            let top = (PAD + i as i32 * ROW) * scale;
            if self.hovered == Some(i) {
                for y in top..top + ROW * scale {
                    for x in PAD * scale / 2..c.w - PAD * scale / 2 {
                        c.blend(x, y, 255, 0.14);
                    }
                }
            }
            let grey = if command.is_some() { 240 } else { 150 };
            text(&mut c, label, (PAD + 12) as f32 * s, top as f32 + ROW as f32 * 0.7 * s, TEXT * s, grey);
        }
        c.border(bar::RADIUS as f32 * s, scale, |c, x, y, d| {
            c.blend(x, y, 255, 0.2 * coverage(-d - s));
            c.fade(x, y, coverage(d));
        });
        c
    }
}

fn font() -> FontRef<'static> {
    FontRef::try_from_slice(include_bytes!("../../assets/DejaVuSans-ascii.ttf")).expect("the bundled font is valid")
}

fn text_width(t: &str, size: f32) -> f32 {
    let font = font();
    let f = font.as_scaled(PxScale::from(size));
    t.chars().map(|ch| f.h_advance(f.glyph_id(ch))).sum()
}

fn text(c: &mut Canvas, t: &str, mut x: f32, baseline: f32, size: f32, grey: u8) {
    let font = font();
    let f = font.as_scaled(PxScale::from(size));
    for ch in t.chars() {
        let id = f.glyph_id(ch);
        if let Some(o) = font.outline_glyph(id.with_scale_and_position(size, point(x, baseline))) {
            let b = o.px_bounds();
            o.draw(|gx, gy, a| c.blend(b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, grey, a));
        }
        x += f.h_advance(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_pixels() {
        let c = bar(200, 60, 1, 100, true, false);
        let at = |x: i32, y: i32| c.px[(y * c.w + x) as usize];
        assert_eq!(at(0, 0), 0); // rounded corner
        assert_eq!(at(50, 30), 0xff00_0000); // tint
        assert!(at(100, 0) > 0xff80_0000); // outline
        assert_eq!(bar(200, 60, 1, 0, false, false).px[30 * 200 + 50], 0);
    }

    #[test]
    fn menu_rows() {
        let m = Menu::new(bar::menu(bar::Blur::Fixed, 35, 1, false));
        assert_eq!(m.row_at(20, PAD + 1), None); // caption
        let quit = m.rows.len() - 1;
        assert_eq!(m.row_at(20, PAD + quit as i32 * ROW + 5), Some(quit));
        assert_eq!(m.row_at(20, m.h + 40), None);
        assert_eq!(m.paint(2).px.len() as i32, m.w * m.h * 4);
    }
}
