//! macOS backend: a borderless panel above everything, blurred by the window server.
//!
//! The blur uses a private WindowServer call that terminals such as kitty and Ghostty also rely
//! on, because AppKit has no public blur with an adjustable radius. It is looked up at run time,
//! and if it is ever gone, a standard AppKit blur material takes its place.
//!
//! AppKit measures y upwards. Positions here are stored with y negated, so that the shared code
//! can treat it as growing downwards.

use crate::bar::{self, Blur, Command, Rect, Settings, Zone};
use objc2::{define_class, msg_send, rc::Retained, runtime::AnyObject, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::{
    cell::{Cell, OnceCell},
    ffi::{c_char, c_int, c_void},
};

const DEFAULT_BLUR: i32 = 50;
const DEFAULT_TINT: i32 = 0;
/// Same as CGWindowLevelForKey(kCGScreenSaverWindowLevelKey): above fullscreen apps.
const LEVEL: NSWindowLevel = 1000;

type DefaultConnection = unsafe extern "C" fn() -> *mut c_void;
type SetBlurRadius = unsafe extern "C" fn(*mut c_void, usize, c_int) -> i32;

/// The private blur functions, if this version of macOS has them.
fn window_server_blur() -> Option<(DefaultConnection, SetBlurRadius)> {
    extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
    unsafe {
        let connection = dlsym(RTLD_DEFAULT, c"CGSDefaultConnectionForThread".as_ptr());
        let set_radius = dlsym(RTLD_DEFAULT, c"CGSSetWindowBackgroundBlurRadius".as_ptr());
        if connection.is_null() || set_radius.is_null() {
            return None;
        }
        Some((
            std::mem::transmute::<*mut c_void, DefaultConnection>(connection),
            std::mem::transmute::<*mut c_void, SetBlurRadius>(set_radius),
        ))
    }
}

struct Drag {
    zone: Zone,
    from: (i32, i32),
    start: Rect,
}

struct State {
    panel: OnceCell<Retained<NSPanel>>,
    blur_functions: Option<(DefaultConnection, SetBlurRadius)>,
    blur: Cell<i32>,
    tint: Cell<i32>,
    wheel: Cell<f64>,
    hover: Cell<bool>,
    lit: Cell<bool>,
    closing: Cell<bool>,
    drag: Cell<Option<Drag>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SubtitleHiderBar"]
    #[ivars = State]
    struct BarView;

    unsafe impl NSObjectProtocol for BarView {}

    impl BarView {
        /// Puts the origin at the top left, like the shared code.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// React to the first click even though another app is active.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if event.modifierFlags().contains(NSEventModifierFlags::Control) {
                return self.show_menu(event);
            }
            if self.over_close() {
                self.ivars().closing.set(true);
                return;
            }
            self.ivars().drag.set(Some(Drag { zone: self.zone(), from: mouse(), start: self.rect() }));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {
            if let Some(d) = self.ivars().drag.take() {
                let (x, y) = mouse();
                self.place(d.zone.drag(d.start, x - d.from.0, y - d.from.1, bar::MIN_W, bar::MIN_H));
                self.ivars().drag.set(Some(d));
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            if self.ivars().closing.take() && self.over_close() {
                self.run(Command::Quit);
            }
            if self.ivars().drag.take().is_some() {
                self.save();
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.show_menu(event);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.hover(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.hover(false);
            NSCursor::arrowCursor().set();
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, _event: &NSEvent) {
            self.hover(true);
            self.update_cursor();
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let s = self.ivars();
            let delta = event.scrollingDeltaY();
            // Trackpads report distances, which add up; wheels report accelerated notches.
            let notches = if event.hasPreciseScrollingDeltas() {
                let total = s.wheel.get() + delta / 15.0;
                s.wheel.set(total.fract());
                total.trunc() as i32
            } else if delta == 0.0 {
                0
            } else {
                delta.signum() as i32
            };
            let command = match (event.modifierFlags().contains(NSEventModifierFlags::Command), notches > 0) {
                (false, true) => Command::BlurUp,
                (false, false) => Command::BlurDown,
                (true, true) => Command::TintUp,
                (true, false) => Command::TintDown,
            };
            for _ in 0..notches.abs() {
                self.run(command);
            }
        }

        #[unsafe(method(pick:))]
        fn pick(&self, item: &NSMenuItem) {
            if let Some((_, Some(command))) = self.menu_rows().get(item.tag() as usize) {
                self.run(*command);
            }
        }
    }
);

impl BarView {
    fn new(mtm: MainThreadMarker, frame: NSRect, settings: &Settings) -> Retained<BarView> {
        let this = BarView::alloc(mtm).set_ivars(State {
            panel: OnceCell::new(),
            blur_functions: window_server_blur(),
            blur: Cell::new(settings.blur.unwrap_or(DEFAULT_BLUR)),
            tint: Cell::new(settings.tint.unwrap_or(DEFAULT_TINT)),
            wheel: Cell::new(0.0),
            hover: Cell::new(false),
            lit: Cell::new(false),
            closing: Cell::new(false),
            drag: Cell::new(None),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn panel(&self) -> &NSPanel {
        self.ivars().panel.get().expect("set before the window is shown")
    }

    fn rect(&self) -> Rect {
        from_ns(self.panel().frame())
    }

    fn place(&self, r: Rect) {
        self.panel().setFrame_display(to_ns(r), true);
    }

    /// The mouse relative to the bar.
    fn local(&self) -> (i32, i32) {
        let ((x, y), r) = (mouse(), self.rect());
        (x - r.x, y - r.y)
    }

    fn over_close(&self) -> bool {
        let ((x, y), r) = (self.local(), self.rect());
        bar::on_close(r.w, r.h, x, y)
    }

    fn zone(&self) -> Zone {
        let ((x, y), r) = (self.local(), self.rect());
        Zone::at(r.w, r.h, x, y, bar::GRIP)
    }

    fn hover(&self, inside: bool) {
        let (s, lit) = (self.ivars(), inside && self.over_close());
        if s.hover.replace(inside) != inside || s.lit.replace(lit) != lit {
            s.lit.set(lit);
            self.setNeedsDisplay(true);
        }
    }

    #[allow(deprecated)] // the replacements need macOS 15
    fn update_cursor(&self) {
        let cursor = match self.zone() {
            _ if self.over_close() => NSCursor::arrowCursor(),
            z if z.left || z.right => NSCursor::resizeLeftRightCursor(),
            z if z.top || z.bottom => NSCursor::resizeUpDownCursor(),
            _ => NSCursor::openHandCursor(),
        };
        cursor.set();
    }

    fn apply(&self) {
        let s = self.ivars();
        if let Some((connection, set_radius)) = s.blur_functions {
            // A radius of 0 is said to turn the window's blur off for good, and more than 64 to
            // misbehave, so stay in between.
            let radius = 1 + s.blur.get() * 63 / 100;
            unsafe { set_radius(connection(), self.panel().windowNumber() as usize, radius) };
        }
        self.setNeedsDisplay(true);
    }

    fn save(&self) {
        let s = self.ivars();
        Settings { rect: Some(self.rect()), blur: Some(s.blur.get()), tint: Some(s.tint.get()), output: None }.save();
    }

    fn run(&self, command: Command) {
        let s = self.ivars();
        let step = |cell: &Cell<i32>, by: i32| cell.set((cell.get() + by).clamp(0, 100));
        match command {
            Command::BlurUp => step(&s.blur, bar::STEP),
            Command::BlurDown => step(&s.blur, -bar::STEP),
            Command::TintUp => step(&s.tint, bar::STEP),
            Command::TintDown => step(&s.tint, -bar::STEP),
            Command::Reset => {
                s.blur.set(DEFAULT_BLUR);
                s.tint.set(DEFAULT_TINT);
                if let Some(screen) = self.panel().screen() {
                    self.place(Rect::default_in(from_ns(screen.frame())));
                }
            }
            Command::NextMonitor | Command::WindowMenu => {}
            Command::Quit => {
                self.save();
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            }
        }
        self.apply();
        self.save();
    }

    fn menu_rows(&self) -> Vec<(String, Option<Command>)> {
        let s = self.ivars();
        let blur = if s.blur_functions.is_some() { Blur::Adjustable(s.blur.get()) } else { Blur::Fixed };
        bar::menu(blur, s.tint.get(), 1, false)
    }

    fn show_menu(&self, event: &NSEvent) {
        let menu = NSMenu::new(self.mtm());
        menu.setAutoenablesItems(false);
        for (i, (label, command)) in self.menu_rows().iter().enumerate() {
            if i > 0 && (command.is_none() || *command == Some(Command::Reset)) {
                menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
            }
            let item =
                unsafe { menu.addItemWithTitle_action_keyEquivalent(&NSString::from_str(label), Some(sel!(pick:)), &NSString::new()) };
            let target: &AnyObject = self;
            unsafe { item.setTarget(Some(target)) };
            item.setTag(i as isize);
            item.setEnabled(command.is_some());
        }
        NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
    }

    fn draw(&self) {
        let s = self.ivars();
        let size = self.bounds().size;
        let grey = |white: f64, alpha: f64| NSColor::colorWithWhite_alpha(white, alpha);
        let rounded = |inset: f64| {
            let r = NSRect::new(NSPoint::new(inset, inset), NSSize::new(size.width - 2.0 * inset, size.height - 2.0 * inset));
            let radius = f64::from(bar::RADIUS) - inset;
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius)
        };
        // Never fully transparent: the window server may ignore such areas for blur and clicks.
        grey(0.0, (f64::from(s.tint.get()) / 100.0).max(0.02)).setFill();
        rounded(0.0).fill();
        if s.hover.get() {
            grey(1.0, 0.63).setStroke();
            rounded(0.5).stroke();
        }
        // A white cross on a wider dark one, so that it shows on any background.
        let (x, y) = bar::close_pos(size.width as i32, size.height as i32);
        let (near, far) = (f64::from(bar::CLOSE_INSET), f64::from(bar::CLOSE_SIZE - bar::CLOSE_INSET));
        let opacity = f64::from(if s.lit.get() { bar::CLOSE_LIT } else { bar::CLOSE_FAINT });
        let at = |dx: f64, dy: f64| NSPoint::new(f64::from(x) + dx, f64::from(y) + dy);
        let cross = NSBezierPath::bezierPath();
        cross.setLineCapStyle(NSLineCapStyle::Round);
        cross.moveToPoint(at(near, near));
        cross.lineToPoint(at(far, far));
        cross.moveToPoint(at(near, far));
        cross.lineToPoint(at(far, near));
        for (width, white, alpha) in [(3.5, 0.0, 0.8), (1.5, 1.0, 1.0)] {
            grey(white, alpha * opacity).setStroke();
            cross.setLineWidth(width);
            cross.stroke();
        }
    }
}

fn mouse() -> (i32, i32) {
    let p = NSEvent::mouseLocation();
    (p.x.floor() as i32, (-p.y).floor() as i32)
}

fn from_ns(r: NSRect) -> Rect {
    let (w, h) = (r.size.width.round() as i32, r.size.height.round() as i32);
    Rect { x: r.origin.x.round() as i32, y: -(r.origin.y.round() as i32) - h, w, h }
}

fn to_ns(r: Rect) -> NSRect {
    NSRect::new(NSPoint::new(r.x.into(), (-r.y - r.h).into()), NSSize::new(r.w.into(), r.h.into()))
}

/// The saved position, pulled back into view if its monitor is gone.
fn starting_rect(mtm: MainThreadMarker, saved: Option<Rect>) -> Rect {
    let screens: Vec<Rect> = NSScreen::screens(mtm).iter().map(|s| from_ns(s.frame())).collect();
    let main = screens.first().copied().unwrap_or(Rect { x: 0, y: -800, w: 1280, h: 800 });
    let Some(r) = saved else { return Rect::default_in(main) };
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    let on = |s: &&Rect| (s.x..s.x + s.w).contains(&cx) && (s.y..s.y + s.h).contains(&cy);
    r.fit(screens.iter().find(on).copied().unwrap_or(main))
}

pub fn run() -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("must start on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    // No Dock icon, and no taking over the menu bar from the video player.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let settings = Settings::load();
    let frame = to_ns(starting_rect(mtm, settings.rect));
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let panel =
        NSPanel::initWithContentRect_styleMask_backing_defer(NSPanel::alloc(mtm), frame, style, NSBackingStoreType::Buffered, false);
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setTitle(&NSString::from_str(bar::TITLE));
    panel.setLevel(LEVEL);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel.setHidesOnDeactivate(false);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    // Setting this at all makes nearly transparent areas clickable.
    panel.setIgnoresMouseEvents(false);

    let content = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::new(0.0, 0.0), frame.size));
    let view = BarView::new(mtm, content.bounds(), &settings);
    let resize = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    if view.ivars().blur_functions.is_none() {
        let material = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), content.bounds());
        material.setMaterial(NSVisualEffectMaterial::HUDWindow);
        material.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        material.setState(NSVisualEffectState::Active);
        material.setAutoresizingMask(resize);
        content.addSubview(&material);
    }
    view.setAutoresizingMask(resize);
    content.addSubview(&view);
    let tracking = NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::ActiveAlways
        | NSTrackingAreaOptions::InVisibleRect;
    let owner: &AnyObject = &view;
    let area =
        unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), view.bounds(), tracking, Some(owner), None) };
    view.addTrackingArea(&area);
    panel.setContentView(Some(&content));
    let _ = view.ivars().panel.set(panel.clone());

    panel.orderFrontRegardless();
    view.apply();
    app.run();
    Ok(())
}
