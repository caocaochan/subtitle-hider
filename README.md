# Subtitle Hider

A small blur bar that sits on top of everything and hides hardcoded subtitles. The desktop itself
does the blurring, so nothing is recorded and no screen-recording permission is needed.

## Download

- [Windows x64](https://github.com/caocaochan/subtitle-hider/releases/latest/download/subtitle-hider-windows-x64.exe)
- [macOS, Intel and Apple silicon](https://github.com/caocaochan/subtitle-hider/releases/latest/download/subtitle-hider-macos-universal.zip)
- [Linux x64](https://github.com/caocaochan/subtitle-hider/releases/latest/download/subtitle-hider-linux-x64.tar.gz), glibc 2.35 or newer

These always point to the newest version; older ones are on the [releases page](https://github.com/caocaochan/subtitle-hider/releases). The programs
are not signed, so Windows SmartScreen may warn on the first start, and macOS needs the app allowed
under System Settings > Privacy & Security.

## Use

| Action | How |
|---|---|
| Move | Drag the bar |
| Resize | Drag an edge or corner |
| Blur strength (Windows, macOS) | Scroll |
| Black tint | Ctrl+scroll (Windows), Cmd+scroll (macOS), scroll (Linux) |
| Menu | Right-click |
| Quit | The faint X in the top right corner, or the menu |

The bar never takes keyboard focus on Windows, macOS, X11 and most Wayland desktops, so the video
player's shortcuts keep working. Position, size and strength are remembered.

## Platforms

| | Blur | Stays on top |
|---|---|---|
| Windows 10 1903+ / 11 | Adjustable | Yes |
| macOS 11+ | Adjustable | Yes |
| KDE Plasma 6.7+, niri 26.04+, Hyprland 0.56+ | Set by the desktop | Yes |
| GNOME 51+ | Set by the desktop | Right-click, "Keep on top…", then "Always on Top", each time it starts |
| Other Linux desktops, X11 | None: the bar is black | Yes, except on older GNOME, as above |

- **Tested:** Windows 11, and on Linux KDE Plasma 6.8, GNOME 51, niri 26.12 and X11 with Openbox.
- **Partly tested:** macOS. Automated screenshots show the blur, tint and rounded corners working, but
  nobody has tried the mouse controls, the menu or fullscreen video there yet.
- **Not tested:** Hyprland, COSMIC and Windows 10.
- **Exclusive fullscreen** on Windows covers the bar. Borderless fullscreen, which browsers and most
  players use, does not.
- **niri** blurs the wallpaper instead of the video unless told otherwise. Add to its config:

  ```kdl
  layer-rule {
      match namespace="subtitle-hider"
      background-effect { xray false; }
  }
  ```
- **X11** window managers cannot be asked to blur, so the bar starts out solid black, and lowering the
  tint shows the text. With picom, switch on its own blur and then scroll the tint down:

  ```
  backend = "glx";
  blur: { method = "dual_kawase"; strength = 8; };
  ```
- **macOS** blur uses a private system call, so the app cannot go in the App Store. Without that call
  it falls back to a standard blur of fixed strength. The app is not notarized, so the first start
  has to be allowed under System Settings > Privacy & Security.

## Build

`cargo build --release` on each system; the program is `target/release/subtitle-hider`. It needs no
system libraries beyond the C library on Linux. On macOS, `sh macos/bundle.sh
target/release/subtitle-hider dist` makes an app bundle.

`.github/workflows/build.yml` builds all three on GitHub, and also runs the macOS version and saves
screenshots of it.

Settings are in `%APPDATA%\SubtitleHider`, `~/Library/Application Support/SubtitleHider` or
`~/.config/subtitle-hider`. Set `SUBTITLE_HIDER_CONFIG_DIR` to use another folder.

## License

[MIT](LICENSE). The Linux version includes a subset of the DejaVu Sans font, which has its own
[license](assets/DejaVu-LICENSE.txt).
