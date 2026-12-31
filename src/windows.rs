//! Windows backend: a topmost popup whose content is a DWM composition visual that samples
//! and blurs whatever is behind the window. Nothing is captured.

use crate::bar::{self, Blur, Command, Rect, Settings, Zone};
use std::cell::Cell;
use windows::{
    core::*,
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::*,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            WinRT::{Composition::*, Graphics::Direct2D::*, *},
        },
        UI::{Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    UI::{
        Color,
        Composition::{Desktop::DesktopWindowTarget, *},
    },
};
use windows_numerics::{Vector2, Vector3};

const DEFAULT_BLUR: i32 = 50;
const DEFAULT_TINT: i32 = 0;

/// Direct2D's Gaussian blur, described the way the compositor wants it.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct GaussianBlur {
    source: IGraphicsEffectSource,
}

impl IGraphicsEffect_Impl for GaussianBlur_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok("Blur".into())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for GaussianBlur_Impl {}

impl IGraphicsEffectD2D1Interop_Impl for GaussianBlur_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(GUID::from_u128(0x1feb6d69_2fe6_4ac9_8c58_1d7f93e7a6a5)) // CLSID_D2D1GaussianBlur
    }
    /// Only the radius is named, which is what makes it changeable at run time.
    fn GetNamedPropertyMapping(&self, name: &PCWSTR, index: *mut u32, mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> {
        if !unsafe { name.to_string() }.is_ok_and(|n| n == "Sigma") {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            *index = 0;
            *mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT;
        }
        Ok(())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(3)
    }
    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match index {
            0 => PropertyValue::CreateSingle(30.0)?.cast(), // standard deviation
            1 => PropertyValue::CreateUInt32(1)?.cast(),    // balanced quality
            2 => PropertyValue::CreateUInt32(1)?.cast(),    // hard border: don't fade out at the edges
            _ => Err(E_INVALIDARG.into()),
        }
    }
    fn GetSource(&self, _: u32) -> Result<IGraphicsEffectSource> {
        Ok(self.source.clone())
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
}

/// The visual tree: blurred backdrop, black tint, an outline shown while hovering, and the
/// close button. All of it is clipped to a rounded rectangle.
struct Visuals {
    _target: DesktopWindowTarget,
    blur: CompositionEffectBrush,
    tint: SpriteVisual,
    outline: ShapeVisual,
    outline_shape: CompositionSpriteShape,
    outline_path: CompositionRoundedRectangleGeometry,
    clip_path: CompositionRoundedRectangleGeometry,
    close: ShapeVisual,
}

impl Visuals {
    fn new(compositor: &Compositor, hwnd: HWND) -> Result<Visuals> {
        const FILL: Vector2 = Vector2 { X: 1.0, Y: 1.0 };
        let color = |a, v| compositor.CreateColorBrushWithColor(Color { A: a, R: v, G: v, B: v });
        let source = CompositionEffectSourceParameter::Create(h!("backdrop"))?;
        let effect: IGraphicsEffect = GaussianBlur { source: source.cast()? }.into();
        let blur = compositor.CreateEffectFactoryWithProperties(&effect, &windows_collections_iterable(&["Blur.Sigma"]))?.CreateBrush()?;
        blur.SetSourceParameter(h!("backdrop"), &compositor.CreateBackdropBrush()?)?;

        let root = compositor.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(FILL)?;
        let clip_path = compositor.CreateRoundedRectangleGeometry()?;
        root.SetClip(&compositor.CreateGeometricClipWithGeometry(&clip_path)?)?;

        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetRelativeSizeAdjustment(FILL)?;
        backdrop.SetBrush(&blur)?;
        let tint = compositor.CreateSpriteVisual()?;
        tint.SetRelativeSizeAdjustment(FILL)?;
        tint.SetBrush(&color(255, 0)?)?;

        let outline = compositor.CreateShapeVisual()?;
        outline.SetRelativeSizeAdjustment(FILL)?;
        outline.SetIsVisible(false)?;
        let outline_path = compositor.CreateRoundedRectangleGeometry()?;
        let outline_shape = compositor.CreateSpriteShapeWithGeometry(&outline_path)?;
        outline_shape.SetStrokeBrush(&color(160, 255)?)?;
        outline.Shapes()?.Append(&outline_shape)?;

        // A white cross on a wider dark one, so that it shows on any background. It is drawn in
        // logical pixels and scaled as a whole.
        let close = compositor.CreateShapeVisual()?;
        let size = bar::CLOSE_SIZE as f32;
        let (near, far) = (bar::CLOSE_INSET as f32, size - bar::CLOSE_INSET as f32);
        close.SetSize(Vector2 { X: size, Y: size })?;
        close.SetOpacity(bar::CLOSE_FAINT)?;
        for (width, brush) in [(3.5, color(200, 0)?), (1.5, color(255, 255)?)] {
            for (y0, y1) in [(near, far), (far, near)] {
                let line = compositor.CreateLineGeometry()?;
                line.SetStart(Vector2 { X: near, Y: y0 })?;
                line.SetEnd(Vector2 { X: far, Y: y1 })?;
                let shape = compositor.CreateSpriteShapeWithGeometry(&line)?;
                shape.SetStrokeBrush(&brush)?;
                shape.SetStrokeThickness(width)?;
                shape.SetStrokeStartCap(CompositionStrokeCap::Round)?;
                shape.SetStrokeEndCap(CompositionStrokeCap::Round)?;
                close.Shapes()?.Append(&shape)?;
            }
        }

        let children = root.Children()?;
        children.InsertAtTop(&backdrop)?;
        children.InsertAtTop(&tint)?;
        children.InsertAtTop(&outline)?;
        children.InsertAtTop(&close)?;

        let target = unsafe { compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)? };
        target.SetRoot(&root)?;
        Ok(Visuals { _target: target, blur, tint, outline, outline_shape, outline_path, clip_path, close })
    }

    /// Fits the shapes to a window of (w, h) physical pixels.
    fn layout(&self, w: i32, h: i32, scale: f32) -> Result<()> {
        let (line, radius) = (scale.round().max(1.0), bar::RADIUS as f32 * scale);
        let (fw, fh) = (w as f32, h as f32);
        self.clip_path.SetSize(Vector2 { X: fw, Y: fh })?;
        self.clip_path.SetCornerRadius(Vector2 { X: radius, Y: radius })?;
        // Strokes are centred on the path, so move it in by half the line width.
        self.outline_shape.SetStrokeThickness(line)?;
        self.outline_path.SetOffset(Vector2 { X: line / 2.0, Y: line / 2.0 })?;
        self.outline_path.SetSize(Vector2 { X: fw - line, Y: fh - line })?;
        self.outline_path.SetCornerRadius(Vector2 { X: radius - line / 2.0, Y: radius - line / 2.0 })?;
        let (x, y) = bar::close_pos((fw / scale) as i32, (fh / scale) as i32);
        self.close.SetOffset(Vector3 { X: x as f32 * scale, Y: y as f32 * scale, Z: 0.0 })?;
        self.close.SetScale(Vector3 { X: scale, Y: scale, Z: 1.0 })
    }
}

fn windows_collections_iterable(items: &[&str]) -> windows_collections::IIterable<HSTRING> {
    items.iter().map(|s| HSTRING::from(*s)).collect::<Vec<_>>().into()
}

struct Drag {
    zone: Zone,
    from: POINT,
    start: Rect,
}

struct App {
    visuals: Visuals,
    /// The left button went down on the close button.
    closing: Cell<bool>,
    blur: Cell<i32>,
    tint: Cell<i32>,
    wheel: Cell<i32>,
    hovered: Cell<bool>,
    drag: Cell<Option<Drag>>,
}

impl App {
    fn apply(&self, hwnd: HWND) {
        // At 100% the blur's standard deviation is 60 logical pixels.
        let sigma = self.blur.get() as f32 * 0.6 * scale(hwnd);
        let _ = self.visuals.blur.Properties().and_then(|p| p.InsertScalar(h!("Blur.Sigma"), sigma));
        let _ = self.visuals.tint.SetOpacity(self.tint.get() as f32 / 100.0);
        self.layout(hwnd);
    }

    fn layout(&self, hwnd: HWND) {
        let r = rect_of(hwnd);
        let _ = self.visuals.layout(r.w, r.h, scale(hwnd));
    }

    fn light_close(&self, lit: bool) {
        let _ = self.visuals.close.SetOpacity(if lit { bar::CLOSE_LIT } else { bar::CLOSE_FAINT });
    }

    fn save(&self, hwnd: HWND) {
        Settings { rect: Some(rect_of(hwnd)), blur: Some(self.blur.get()), tint: Some(self.tint.get()), output: None }.save();
    }

    fn run(&self, hwnd: HWND, command: Command) {
        let step = |cell: &Cell<i32>, by: i32| cell.set((cell.get() + by).clamp(0, 100));
        match command {
            Command::BlurUp => step(&self.blur, bar::STEP),
            Command::BlurDown => step(&self.blur, -bar::STEP),
            Command::TintUp => step(&self.tint, bar::STEP),
            Command::TintDown => step(&self.tint, -bar::STEP),
            Command::Reset => {
                self.blur.set(DEFAULT_BLUR);
                self.tint.set(DEFAULT_TINT);
                place(hwnd, Rect::default_in(work_area(hwnd)));
            }
            Command::NextMonitor | Command::WindowMenu => {}
            Command::Quit => {
                let _ = unsafe { DestroyWindow(hwnd) };
                return;
            }
        }
        self.apply(hwnd);
        self.save(hwnd);
    }

    fn show_menu(&self, hwnd: HWND) {
        let rows = bar::menu(Blur::Adjustable(self.blur.get()), self.tint.get(), 1, false);
        let picked = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            for (i, (label, command)) in rows.iter().enumerate() {
                if i > 0 && (command.is_none() || *command == Some(Command::Reset)) {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                }
                let flags = if command.is_some() { MF_STRING } else { MF_STRING | MF_GRAYED };
                let _ = AppendMenuW(menu, flags, i + 1, &HSTRING::from(label.as_str()));
            }
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            // A menu only closes on an outside click if its owner is in the foreground, so take
            // focus briefly and give it back to the video player afterwards.
            let previous = GetForegroundWindow();
            let _ = SetForegroundWindow(hwnd);
            let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None).0;
            let _ = DestroyMenu(menu);
            if !previous.is_invalid() && previous != hwnd {
                let _ = SetForegroundWindow(previous);
            }
            id
        };
        if let Some((_, Some(command))) = usize::try_from(picked - 1).ok().and_then(|i| rows.get(i)) {
            self.run(hwnd, *command);
        }
    }
}

fn scale(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
}

fn scaled(hwnd: HWND, v: i32) -> i32 {
    (v as f32 * scale(hwnd)).round() as i32
}

fn from_win(r: RECT) -> Rect {
    Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
}

fn rect_of(hwnd: HWND) -> Rect {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    from_win(r)
}

fn monitor_rect(monitor: HMONITOR) -> Rect {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    from_win(info.rcMonitor)
}

fn work_area(hwnd: HWND) -> Rect {
    monitor_rect(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

fn place(hwnd: HWND, r: Rect) {
    let _ = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), r.x, r.y, r.w, r.h, SWP_NOACTIVATE) };
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

fn zone(hwnd: HWND, p: POINT) -> Zone {
    let r = rect_of(hwnd);
    Zone::at(r.w, r.h, p.x - r.x, p.y - r.y, scaled(hwnd, bar::GRIP))
}

fn on_close(hwnd: HWND, p: POINT) -> bool {
    let (r, s) = (rect_of(hwnd), scale(hwnd));
    let logical = |v: i32| (v as f32 / s) as i32;
    bar::on_close(logical(r.w), logical(r.h), logical(p.x - r.x), logical(p.y - r.y))
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let app = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App).as_ref() };
    let Some(app) = app else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    match msg {
        // Never take focus from the video player, so its keyboard shortcuts keep working.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR if on_close(hwnd, cursor()) => {
            unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
            return LRESULT(1);
        }
        WM_SETCURSOR => {
            let z = zone(hwnd, cursor());
            let shape = match z {
                Zone { left: true, top: true, .. } | Zone { right: true, bottom: true, .. } => IDC_SIZENWSE,
                Zone { right: true, top: true, .. } | Zone { left: true, bottom: true, .. } => IDC_SIZENESW,
                Zone { left: true, .. } | Zone { right: true, .. } => IDC_SIZEWE,
                Zone { top: true, .. } | Zone { bottom: true, .. } => IDC_SIZENS,
                _ => IDC_SIZEALL,
            };
            unsafe { SetCursor(LoadCursorW(None, shape).ok()) };
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => {
            let from = cursor();
            if on_close(hwnd, from) {
                app.closing.set(true);
            } else {
                app.drag.set(Some(Drag { zone: zone(hwnd, from), from, start: rect_of(hwnd) }));
            }
            unsafe { SetCapture(hwnd) };
        }
        WM_MOUSEMOVE => {
            if !app.hovered.replace(true) {
                let _ = app.visuals.outline.SetIsVisible(true);
                let mut t =
                    TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut t) };
            }
            if let Some(d) = app.drag.take() {
                let p = cursor();
                place(hwnd, d.zone.drag(d.start, p.x - d.from.x, p.y - d.from.y, scaled(hwnd, bar::MIN_W), scaled(hwnd, bar::MIN_H)));
                app.drag.set(Some(d));
            } else {
                app.light_close(on_close(hwnd, cursor()));
            }
        }
        WM_MOUSELEAVE => {
            app.light_close(false);
            app.hovered.set(false);
            let _ = app.visuals.outline.SetIsVisible(false);
        }
        WM_LBUTTONUP => {
            let close = app.closing.get() && on_close(hwnd, cursor());
            let _ = unsafe { ReleaseCapture() };
            if close {
                app.run(hwnd, Command::Quit);
            }
        }
        WM_SIZE => app.layout(hwnd),
        WM_CAPTURECHANGED => {
            app.closing.set(false);
            if app.drag.take().is_some() {
                app.save(hwnd);
            }
        }
        WM_RBUTTONUP => app.show_menu(hwnd),
        WM_MOUSEWHEEL => {
            // Touchpads and smooth wheels send fractions of a notch, so add them up.
            let total = app.wheel.get() + (wparam.0 >> 16) as i16 as i32;
            let notches = total / WHEEL_DELTA as i32;
            app.wheel.set(total % WHEEL_DELTA as i32);
            let ctrl = wparam.0 & 0x0008 /* MK_CONTROL */ != 0;
            let command = match (ctrl, notches > 0) {
                (false, true) => Command::BlurUp,
                (false, false) => Command::BlurDown,
                (true, true) => Command::TintUp,
                (true, false) => Command::TintDown,
            };
            for _ in 0..notches.abs() {
                app.run(hwnd, command);
            }
        }
        WM_DPICHANGED => {
            // While dragging, the drag decides the size; resizing here would fight it.
            app.apply(hwnd);
        }
        WM_DISPLAYCHANGE => place(hwnd, rect_of(hwnd).fit(work_area(hwnd))),
        WM_DESTROY => {
            app.save(hwnd);
            unsafe { PostQuitMessage(0) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

pub fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _queue = CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?;
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("SubtitleHider");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance, lpszClassName: class, ..Default::default() });

        let settings = Settings::load();
        let rect = match settings.rect {
            // The monitor it was on may be gone, so pull it back into view.
            Some(r) => {
                let win = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
                r.fit(monitor_rect(MonitorFromRect(&win, MONITOR_DEFAULTTONEAREST)))
            }
            None => Rect::default_in(monitor_rect(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY))),
        };
        let hwnd = CreateWindowExW(
            // APPWINDOW gives it a taskbar button, so it can always be found and closed.
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            class,
            &HSTRING::from(bar::TITLE),
            WS_POPUP | WS_SYSMENU,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            None,
            None,
            Some(instance),
            None,
        )?;
        let compositor = Compositor::new()?;
        let app = App {
            visuals: Visuals::new(&compositor, hwnd)?,
            closing: Cell::new(false),
            blur: Cell::new(settings.blur.unwrap_or(DEFAULT_BLUR)),
            tint: Cell::new(settings.tint.unwrap_or(DEFAULT_TINT)),
            wheel: Cell::new(0),
            hovered: Cell::new(false),
            drag: Cell::new(None),
        };
        app.apply(hwnd);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &app as *const App as isize);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    Ok(())
}
