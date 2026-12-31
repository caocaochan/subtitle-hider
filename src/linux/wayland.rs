//! Wayland backend.
//!
//! With layer-shell, the app is one transparent overlay covering a whole monitor. Only the bar
//! takes input and only the area behind the bar is blurred, so the bar moves inside the overlay
//! and the pointer position stays meaningful while it does. The bar's own pixels are on a
//! subsurface. Without layer-shell (GNOME) the bar is an ordinary undecorated window, which the
//! desktop moves and resizes, and which only the user can keep on top.

use super::{
    paint::{self, Canvas, Menu},
    Error,
};
use crate::bar::{self, Blur, Command, Rect, Settings, Zone};
use rustix::fs::{memfd_create, MemfdFlags};
use std::{fs::File, io::Write, os::fd::AsFd};
use wayland_client::{
    delegate_noop,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_output::{self, WlOutput},
        wl_pointer::{self, WlPointer},
        wl_region::WlRegion,
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::{self, WlSurface},
    },
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::{
    ext::background_effect::v1::client::{
        ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
        ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
    },
    wp::{
        cursor_shape::v1::client::{
            wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
            wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
        },
        viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, ResizeEdge, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    },
};
use wayland_protocols_plasma::blur::client::{org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

type Qh = QueueHandle<App>;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

struct Globals {
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    shm: WlShm,
    viewporter: WpViewporter,
    seat: WlSeat,
    layer_shell: Option<ZwlrLayerShellV1>,
    wm_base: Option<XdgWmBase>,
    cursor_shapes: Option<WpCursorShapeManagerV1>,
    effects: Option<ExtBackgroundEffectManagerV1>,
    kde_blur: Option<OrgKdeKwinBlurManager>,
}

struct Output {
    global: u32,
    obj: WlOutput,
    name: Option<String>,
    scale: i32,
}

enum Role {
    Layer(ZwlrLayerSurfaceV1),
    Window(XdgSurface, XdgToplevel),
}

impl Role {
    fn is_layer(&self) -> bool {
        matches!(self, Role::Layer(_))
    }
}

/// Everything that belongs to one incarnation of the bar on a monitor.
struct Bar {
    role: Role,
    main: WlSurface,
    viewport: WpViewport,
    effect: Option<ExtBackgroundEffectSurfaceV1>,
    kde_effect: Option<OrgKdeKwinBlur>,
    surface: WlSurface,
    sub: WlSubsurface,
    configured: bool,
    /// What the bar's buffer currently shows.
    drawn: Option<Look>,
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    w: i32,
    h: i32,
    scale: i32,
    tint: i32,
    hover: bool,
    lit: bool,
}

struct OpenMenu {
    menu: Menu,
    surface: WlSurface,
    sub: WlSubsurface,
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    None,
    Bar,
    Menu,
}

struct App {
    g: Globals,
    qh: Qh,
    outputs: Vec<Output>,
    output: Option<String>,
    bar: Option<Bar>,
    /// The bar within the main surface; in window mode this is the whole surface.
    rect: Option<Rect>,
    screen: Rect,
    tint: Option<i32>,
    can_blur: bool,
    pointer: Option<(WlPointer, Option<WpCursorShapeDeviceV1>)>,
    focus: Focus,
    enter_serial: u32,
    shape: Option<Shape>,
    pos: (f64, f64),
    drag: Option<(Zone, (f64, f64), Rect)>,
    closing: bool,
    /// Distance scrolled in this pointer frame, and the exact number of notches if known.
    axis: (f64, Option<f64>),
    /// Notches not yet acted on.
    wheel: f64,
    menu: Option<OpenMenu>,
    dirty: bool,
    frame_pending: bool,
    quit: bool,
}

pub fn run() -> Result<(), Error> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let settings = Settings::load();
    let g = Globals {
        compositor: globals.bind(&qh, 4..=6, ())?,
        subcompositor: globals.bind(&qh, 1..=1, ())?,
        shm: globals.bind(&qh, 1..=1, ())?,
        viewporter: globals.bind(&qh, 1..=1, ())?,
        seat: globals.bind(&qh, 5..=8, ())?,
        layer_shell: globals.bind(&qh, 1..=4, ()).ok(),
        wm_base: globals.bind(&qh, 1..=5, ()).ok(),
        cursor_shapes: globals.bind(&qh, 1..=1, ()).ok(),
        effects: globals.bind(&qh, 1..=1, ()).ok(),
        kde_blur: globals.bind(&qh, 1..=1, ()).ok(),
    };
    let mut app = App {
        can_blur: g.effects.is_none() && g.kde_blur.is_some(),
        g,
        qh: qh.clone(),
        outputs: Vec::new(),
        output: settings.output,
        bar: None,
        rect: settings.rect,
        screen: Rect { x: 0, y: 0, w: 0, h: 0 },
        tint: settings.tint,
        pointer: None,
        focus: Focus::None,
        enter_serial: 0,
        shape: None,
        pos: (0.0, 0.0),
        drag: None,
        closing: false,
        axis: (0.0, None),
        wheel: 0.0,
        menu: None,
        dirty: false,
        frame_pending: false,
        quit: false,
    };
    for global in globals.contents().clone_list() {
        if global.interface == WlOutput::interface().name {
            app.add_output(globals.registry(), global.name, global.version);
        }
    }
    // Learn monitor names and the blur capability before the first frame.
    queue.roundtrip(&mut app)?;
    app.create_bar()?;
    while !app.quit {
        if app.dirty && !app.frame_pending {
            app.redraw()?;
        }
        queue.blocking_dispatch(&mut app)?;
    }
    app.save();
    Ok(())
}

impl App {
    fn add_output(&mut self, registry: &WlRegistry, global: u32, version: u32) {
        let obj = registry.bind(global, version.min(4), &self.qh, ());
        self.outputs.push(Output { global, obj, name: None, scale: 1 });
    }

    fn create_bar(&mut self) -> Result<(), Error> {
        self.destroy_bar();
        let (g, qh) = (&self.g, &self.qh);
        let main = g.compositor.create_surface(qh, ());
        let surface = g.compositor.create_surface(qh, ());
        let sub = g.subcompositor.get_subsurface(&surface, &main, qh, ());
        let nothing = g.compositor.create_region(qh, ());
        surface.set_input_region(Some(&nothing));
        nothing.destroy();

        let role = if let Some(shell) = &g.layer_shell {
            let output = self.outputs.iter().find(|o| o.name.is_some() && o.name == self.output);
            let layer = shell.get_layer_surface(&main, output.map(|o| &o.obj), Layer::Overlay, "subtitle-hider".into(), qh, ());
            layer.set_anchor(Anchor::all());
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            Role::Layer(layer)
        } else if let Some(base) = &g.wm_base {
            let xdg = base.get_xdg_surface(&main, qh, ());
            let top = xdg.get_toplevel(qh, ());
            top.set_title(bar::TITLE.into());
            top.set_app_id("subtitle-hider".into());
            top.set_min_size(bar::MIN_W, bar::MIN_H);
            Role::Window(xdg, top)
        } else {
            return Err("this Wayland desktop has neither layer-shell nor xdg-shell".into());
        };
        main.commit();
        self.bar = Some(Bar {
            viewport: g.viewporter.get_viewport(&main, qh, ()),
            effect: g.effects.as_ref().map(|m| m.get_background_effect(&main, qh, ())),
            kde_effect: match (&g.effects, &g.kde_blur) {
                (None, Some(m)) => Some(m.create(&main, qh, ())),
                _ => None,
            },
            role,
            main,
            surface,
            sub,
            configured: false,
            drawn: None,
        });
        Ok(())
    }

    fn destroy_bar(&mut self) {
        self.close_menu();
        let Some(b) = self.bar.take() else { return };
        if let Some(e) = b.effect {
            e.destroy();
        }
        if let Some(e) = b.kde_effect {
            e.release();
        }
        b.viewport.destroy();
        b.sub.destroy();
        b.surface.destroy();
        match b.role {
            Role::Layer(l) => l.destroy(),
            Role::Window(x, t) => {
                t.destroy();
                x.destroy();
            }
        }
        b.main.destroy();
        (self.focus, self.drag, self.closing, self.frame_pending) = (Focus::None, None, false, false);
    }

    fn save(&self) {
        Settings { rect: self.rect, blur: None, tint: self.tint, output: self.output.clone() }.save();
    }

    fn tint(&self) -> i32 {
        self.tint.unwrap_or(super::default_tint(self.can_blur))
    }

    fn scale(&self) -> i32 {
        self.outputs.iter().map(|o| o.scale).max().unwrap_or(1)
    }

    fn buffer(&self, c: &Canvas) -> Result<WlBuffer, Error> {
        let mut file = File::from(memfd_create("subtitle-hider", MemfdFlags::CLOEXEC)?);
        file.write_all(&c.bytes())?;
        let pool = self.g.shm.create_pool(file.as_fd(), c.w * c.h * 4, &self.qh, ());
        let buffer = pool.create_buffer(0, c.w, c.h, c.w * 4, wl_shm::Format::Argb8888, &self.qh, ());
        pool.destroy();
        Ok(buffer)
    }

    fn region(&self, rects: impl IntoIterator<Item = Rect>) -> WlRegion {
        let region = self.g.compositor.create_region(&self.qh, ());
        for r in rects {
            region.add(r.x, r.y, r.w, r.h);
        }
        region
    }

    fn redraw(&mut self) -> Result<(), Error> {
        let (Some(rect), Some(b)) = (self.rect, &self.bar) else { return Ok(()) };
        if !b.configured {
            return Ok(());
        }
        self.dirty = false;
        let hover = self.focus == Focus::Bar || self.drag.is_some();
        let look = Look {
            w: rect.w,
            h: rect.h,
            scale: self.scale(),
            tint: self.tint(),
            hover,
            lit: hover && self.drag.is_none() && self.over_close(),
        };
        if b.drawn != Some(look) {
            let buffer = self.buffer(&paint::bar(look.w, look.h, look.scale, look.tint, look.hover, look.lit))?;
            b.surface.set_buffer_scale(look.scale);
            b.surface.attach(Some(&buffer), 0, 0);
            b.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        }
        b.sub.set_position(rect.x, rect.y);
        b.surface.commit();

        if b.drawn.is_none() {
            // The main surface is a single transparent pixel, stretched.
            let buffer = self.buffer(&Canvas { w: 1, h: 1, px: vec![0] })?;
            b.main.attach(Some(&buffer), 0, 0);
            b.main.damage_buffer(0, 0, 1, 1);
        }
        b.viewport.set_destination(self.screen.w, self.screen.h);
        if let Role::Window(xdg, _) = &b.role {
            xdg.set_window_geometry(0, 0, rect.w, rect.h);
        }
        // An open menu closes on a click anywhere, so it needs input from everywhere.
        let input = self.region([if self.menu.is_some() { self.screen } else { rect }]);
        b.main.set_input_region(Some(&input));
        input.destroy();
        let rows = bar::rounded_region(rect.w, rect.h, bar::RADIUS);
        let blur = self.region(rows.into_iter().map(|r| Rect { x: r.x + rect.x, y: r.y + rect.y, ..r }));
        if let Some(e) = &b.effect {
            e.set_blur_region(Some(&blur));
        }
        if let Some(e) = &b.kde_effect {
            e.set_region(Some(&blur));
            e.commit();
        }
        blur.destroy();
        b.main.frame(&self.qh, b.main.clone());
        b.main.commit();
        self.frame_pending = true;
        if let Some(b) = &mut self.bar {
            b.drawn = Some(look);
        }
        Ok(())
    }

    /// The pointer relative to the bar.
    fn local(&self) -> (i32, i32) {
        let r = self.rect.map_or((0, 0), |r| (r.x, r.y));
        (self.pos.0.floor() as i32 - r.0, self.pos.1.floor() as i32 - r.1)
    }

    fn over_close(&self) -> bool {
        let (x, y) = self.local();
        self.rect.is_some_and(|r| bar::on_close(r.w, r.h, x, y))
    }

    fn zone(&self) -> Zone {
        let (x, y) = self.local();
        self.rect.map_or(Zone::default(), |r| Zone::at(r.w, r.h, x, y, bar::GRIP))
    }

    fn update_cursor(&mut self) {
        let shape = match (self.focus, self.zone()) {
            _ if self.focus == Focus::Menu || self.menu.is_some() || self.over_close() => Shape::Default,
            (_, Zone { left: true, top: true, .. } | Zone { right: true, bottom: true, .. }) => Shape::NwseResize,
            (_, Zone { right: true, top: true, .. } | Zone { left: true, bottom: true, .. }) => Shape::NeswResize,
            (_, Zone { left: true, .. } | Zone { right: true, .. }) => Shape::EwResize,
            (_, Zone { top: true, .. } | Zone { bottom: true, .. }) => Shape::NsResize,
            _ => Shape::Move,
        };
        if self.shape != Some(shape) {
            if let Some((_, Some(device))) = &self.pointer {
                device.set_shape(self.enter_serial, shape);
            }
            self.shape = Some(shape);
        }
    }

    fn moved(&mut self) -> Result<(), Error> {
        if let Some((zone, from, start)) = self.drag {
            let (dx, dy) = ((self.pos.0 - from.0).round() as i32, (self.pos.1 - from.1).round() as i32);
            let r = zone.drag(start, dx, dy, bar::MIN_W, bar::MIN_H);
            self.rect = Some(if zone.is_move() { r.fit(self.screen) } else { r.clip(self.screen) });
            self.dirty = true;
            return Ok(());
        }
        if self.focus == Focus::Menu {
            let (x, y) = (self.pos.0 as i32, self.pos.1 as i32);
            if let Some(m) = &mut self.menu {
                let row = m.menu.row_at(x, y);
                if row != m.menu.hovered {
                    m.menu.hovered = row;
                    self.draw_menu()?;
                }
            }
        }
        self.dirty |= self.bar.as_ref().and_then(|b| b.drawn).is_some_and(|d| d.lit != (self.focus == Focus::Bar && self.over_close()));
        self.update_cursor();
        Ok(())
    }

    fn pressed(&mut self, button: u32, serial: u32) -> Result<(), Error> {
        if self.focus == Focus::Menu {
            let row = self.menu.as_ref().and_then(|m| m.menu.hovered.and_then(|i| m.menu.rows[i].1));
            return row.map_or(Ok(()), |c| self.command(c, serial));
        }
        if self.menu.is_some() {
            self.close_menu();
            return Ok(());
        }
        match (button, self.rect, &self.bar) {
            (BTN_LEFT, ..) if self.over_close() => self.closing = true,
            (BTN_LEFT, Some(rect), Some(b)) => match &b.role {
                Role::Layer(_) => self.drag = Some((self.zone(), self.pos, rect)),
                Role::Window(_, top) => match self.zone() {
                    z if z.is_move() => top._move(&self.g.seat, serial),
                    z => top.resize(&self.g.seat, serial, edge(z)),
                },
            },
            (BTN_RIGHT, ..) => self.open_menu()?,
            _ => {}
        }
        Ok(())
    }

    fn released(&mut self) {
        if std::mem::take(&mut self.closing) && self.focus == Focus::Bar && self.over_close() {
            self.quit = true;
        }
        if self.drag.take().is_some() {
            self.dirty = true;
            self.save();
        }
    }

    fn scrolled(&mut self) {
        // Desktops disagree on the distance per wheel notch, so it only counts for touchpads.
        let (distance, exact) = std::mem::take(&mut self.axis);
        self.wheel += exact.unwrap_or(distance / 15.0);
        let notches = self.wheel.trunc();
        self.wheel -= notches;
        if notches != 0.0 {
            self.set_tint(self.tint() - notches as i32 * bar::STEP);
        }
    }

    fn set_tint(&mut self, tint: i32) {
        self.tint = Some(tint.clamp(0, 100));
        self.dirty = true;
        self.save();
    }

    fn command(&mut self, command: Command, serial: u32) -> Result<(), Error> {
        match command {
            Command::BlurUp | Command::BlurDown => {}
            Command::TintUp => self.set_tint(self.tint() + bar::STEP),
            Command::TintDown => self.set_tint(self.tint() - bar::STEP),
            Command::Reset => {
                self.tint = None;
                let window = self.bar.as_ref().is_some_and(|b| !b.role.is_layer());
                if !window {
                    self.rect = Some(Rect::default_in(self.screen));
                }
                self.dirty = true;
                self.save();
            }
            Command::NextMonitor => {
                let at = self.outputs.iter().position(|o| o.name == self.output).unwrap_or(0);
                self.output = self.outputs.get((at + 1) % self.outputs.len().max(1)).and_then(|o| o.name.clone());
                self.create_bar()?;
                self.save();
                return Ok(());
            }
            Command::WindowMenu => {
                // Ask first: the click only counts while the surface it landed on still exists.
                if let Some(Bar { role: Role::Window(_, top), .. }) = &self.bar {
                    top.show_window_menu(&self.g.seat, serial, 0, 0);
                }
                self.close_menu();
                return Ok(());
            }
            Command::Quit => self.quit = true,
        }
        // Keep the menu open so that a step can be repeated, showing the new value.
        let rows = self.menu_rows();
        if let Some(m) = &mut self.menu {
            let hovered = m.menu.hovered;
            m.menu = Menu { hovered, w: m.menu.w, ..Menu::new(rows) };
            self.draw_menu()?;
        }
        Ok(())
    }

    fn menu_rows(&self) -> Vec<(String, Option<Command>)> {
        let window = self.bar.as_ref().is_some_and(|b| !b.role.is_layer());
        let blur = if self.can_blur { Blur::Fixed } else { Blur::Unavailable };
        bar::menu(blur, self.tint(), if window { 1 } else { self.outputs.len() }, window)
    }

    fn open_menu(&mut self) -> Result<(), Error> {
        let menu = Menu::new(self.menu_rows());
        let Some(b) = &self.bar else { return Ok(()) };
        let surface = self.g.compositor.create_surface(&self.qh, ());
        let sub = self.g.subcompositor.get_subsurface(&surface, &b.main, &self.qh, ());
        // Opens upwards, because the bar is normally near the bottom of the screen.
        let mut at = Rect { x: self.pos.0 as i32, y: self.pos.1 as i32 - menu.h, w: menu.w, h: menu.h };
        if b.role.is_layer() {
            at = at.fit(self.screen);
        }
        sub.set_position(at.x, at.y);
        self.menu = Some(OpenMenu { menu, surface, sub });
        self.dirty = true;
        self.draw_menu()?;
        self.update_cursor();
        Ok(())
    }

    /// The menu's content is only shown once the main surface is committed too.
    fn draw_menu(&mut self) -> Result<(), Error> {
        if let Some(m) = &self.menu {
            let scale = self.scale();
            let buffer = self.buffer(&m.menu.paint(scale))?;
            m.surface.set_buffer_scale(scale);
            m.surface.attach(Some(&buffer), 0, 0);
            m.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
            m.surface.commit();
            self.dirty = true;
        }
        Ok(())
    }

    fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            m.sub.destroy();
            m.surface.destroy();
            if self.focus == Focus::Menu {
                self.focus = Focus::None;
            }
            self.dirty = true;
        }
    }

    fn configured(&mut self, w: i32, h: i32) {
        let Some(b) = &mut self.bar else { return };
        b.configured = true;
        self.dirty = true;
        self.screen = Rect { x: 0, y: 0, w, h };
        self.rect = Some(match self.rect {
            _ if !b.role.is_layer() => self.screen,
            Some(r) => r.fit(self.screen),
            None => Rect::default_in(self.screen),
        });
    }
}

fn edge(z: Zone) -> ResizeEdge {
    match z {
        Zone { left: true, top: true, .. } => ResizeEdge::TopLeft,
        Zone { left: true, bottom: true, .. } => ResizeEdge::BottomLeft,
        Zone { right: true, top: true, .. } => ResizeEdge::TopRight,
        Zone { right: true, bottom: true, .. } => ResizeEdge::BottomRight,
        Zone { left: true, .. } => ResizeEdge::Left,
        Zone { right: true, .. } => ResizeEdge::Right,
        Zone { top: true, .. } => ResizeEdge::Top,
        _ => ResizeEdge::Bottom,
    }
}

/// Drawing errors inside an event handler end the program: they mean shared memory is gone.
fn check(app: &mut App, result: Result<(), Error>) {
    if let Err(e) = result {
        eprintln!("subtitle-hider: {e}");
        app.quit = true;
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for App {
    fn event(app: &mut App, registry: &WlRegistry, event: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &Qh) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == WlOutput::interface().name => {
                app.add_output(registry, name, version);
            }
            wl_registry::Event::GlobalRemove { name } => app.outputs.retain(|o| o.global != name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for App {
    fn event(app: &mut App, output: &WlOutput, event: wl_output::Event, _: &(), _: &Connection, _: &Qh) {
        let Some(o) = app.outputs.iter_mut().find(|o| o.obj == *output) else { return };
        match event {
            wl_output::Event::Name { name } => o.name = Some(name),
            wl_output::Event::Scale { factor } => {
                o.scale = factor;
                app.dirty = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, ()> for App {
    fn event(app: &mut App, surface: &WlSurface, event: wl_surface::Event, _: &(), _: &Connection, _: &Qh) {
        // Remember which monitor the desktop picked.
        if let wl_surface::Event::Enter { output } = event {
            if app.bar.as_ref().is_some_and(|b| b.main == *surface && b.role.is_layer()) {
                if let Some(o) = app.outputs.iter().find(|o| o.obj == output) {
                    app.output = o.name.clone();
                }
            }
        }
    }
}

impl Dispatch<WlCallback, WlSurface> for App {
    fn event(app: &mut App, _: &WlCallback, event: wl_callback::Event, surface: &WlSurface, _: &Connection, _: &Qh) {
        if let wl_callback::Event::Done { .. } = event {
            if app.bar.as_ref().is_some_and(|b| b.main == *surface) {
                app.frame_pending = false;
            }
        }
    }
}

impl Dispatch<WlBuffer, ()> for App {
    fn event(_: &mut App, buffer: &WlBuffer, event: wl_buffer::Event, _: &(), _: &Connection, _: &Qh) {
        if let wl_buffer::Event::Release = event {
            buffer.destroy();
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for App {
    fn event(app: &mut App, layer: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, _: &(), _: &Connection, _: &Qh) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer.ack_configure(serial);
                app.configured(width as i32, height as i32);
            }
            zwlr_layer_surface_v1::Event::Closed => {
                // The monitor went away, so let the desktop choose another one.
                app.output = None;
                let result = app.create_bar();
                check(app, result);
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for App {
    fn event(_: &mut App, base: &XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &Qh) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for App {
    fn event(app: &mut App, xdg: &XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &Qh) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            // The size arrived in the toplevel event just before this one.
            app.configured(app.screen.w, app.screen.h);
        }
    }
}

impl Dispatch<XdgToplevel, ()> for App {
    fn event(app: &mut App, _: &XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &Qh) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                let (w, h) = app.rect.map_or((900, 110), |r| (r.w, r.h));
                app.screen.w = if width > 0 { width } else { w }.max(bar::MIN_W);
                app.screen.h = if height > 0 { height } else { h }.max(bar::MIN_H);
            }
            xdg_toplevel::Event::Close => app.quit = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for App {
    fn event(
        app: &mut App,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &Qh,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            app.can_blur = matches!(flags, WEnum::Value(f) if f.contains(ext_background_effect_manager_v1::Capability::Blur));
            app.dirty = true;
        }
    }
}

impl Dispatch<WlSeat, ()> for App {
    fn event(app: &mut App, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &Qh) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = event {
            match (c.contains(wl_seat::Capability::Pointer), app.pointer.is_some()) {
                (true, false) => {
                    let pointer = seat.get_pointer(qh, ());
                    let shape = app.g.cursor_shapes.as_ref().map(|m| m.get_pointer(&pointer, qh, ()));
                    app.pointer = Some((pointer, shape));
                }
                (false, true) => {
                    // An unreleased pointer would keep sending events after the next one arrives.
                    if let Some((pointer, shape)) = app.pointer.take() {
                        if let Some(shape) = shape {
                            shape.destroy();
                        }
                        pointer.release();
                    }
                    (app.focus, app.drag, app.closing, app.dirty) = (Focus::None, None, false, true);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for App {
    fn event(app: &mut App, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &Qh) {
        let result = match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                let menu = app.menu.as_ref().is_some_and(|m| m.surface == surface);
                app.focus = if menu { Focus::Menu } else { Focus::Bar };
                (app.pos, app.enter_serial, app.shape, app.dirty) = ((surface_x, surface_y), serial, None, true);
                app.moved()
            }
            wl_pointer::Event::Leave { .. } => {
                (app.focus, app.dirty) = (Focus::None, true);
                Ok(())
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                app.pos = (surface_x, surface_y);
                app.moved()
            }
            wl_pointer::Event::Button { serial, button, state, .. } => match state {
                WEnum::Value(wl_pointer::ButtonState::Pressed) => app.pressed(button, serial),
                _ => {
                    app.released();
                    Ok(())
                }
            },
            wl_pointer::Event::Axis { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), value, .. } if app.focus == Focus::Bar => {
                app.axis.0 += value;
                Ok(())
            }
            wl_pointer::Event::AxisDiscrete { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), discrete }
                if app.focus == Focus::Bar =>
            {
                app.axis.1 = Some(app.axis.1.unwrap_or(0.0) + f64::from(discrete));
                Ok(())
            }
            wl_pointer::Event::AxisValue120 { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), value120 }
                if app.focus == Focus::Bar =>
            {
                app.axis.1 = Some(app.axis.1.unwrap_or(0.0) + f64::from(value120) / 120.0);
                Ok(())
            }
            wl_pointer::Event::Frame => {
                app.scrolled();
                Ok(())
            }
            _ => Ok(()),
        };
        check(app, result);
    }
}

delegate_noop!(App: ignore WlShm);
delegate_noop!(App: WlCompositor);
delegate_noop!(App: WlSubcompositor);
delegate_noop!(App: WlSubsurface);
delegate_noop!(App: WlShmPool);
delegate_noop!(App: WlRegion);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: WpCursorShapeManagerV1);
delegate_noop!(App: WpCursorShapeDeviceV1);
delegate_noop!(App: ZwlrLayerShellV1);
delegate_noop!(App: ExtBackgroundEffectSurfaceV1);
delegate_noop!(App: OrgKdeKwinBlurManager);
delegate_noop!(App: OrgKdeKwinBlur);
