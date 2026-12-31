//! Linux backends. Wayland is preferred; X11 is used when there is no Wayland session.

mod paint;
mod wayland;
mod x11;

pub type Error = Box<dyn std::error::Error>;

/// Used until the user picks a tint. The desktop decides how strong its blur is, and it is
/// often too weak to hide large text by itself; without any blur the bar has to be opaque.
fn default_tint(blurred: bool) -> i32 {
    if blurred {
        50
    } else {
        100
    }
}

pub fn run() -> Result<(), Error> {
    let set = |k| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET") {
        match wayland::run() {
            Err(e) if e.is::<wayland_client::ConnectError>() && set("DISPLAY") => {}
            done => return done,
        }
    }
    x11::run()
}
