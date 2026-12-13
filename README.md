# Resobar — v0.1 (week 1)

A replacement for the Windows taskbar, built with Rust and Slint.

This version is the bar itself:

- The bar docks to the bottom of your primary monitor and hides the Windows taskbar. It also reserves its strip of the screen, so maximized windows stop above it.
- Pinned apps appear with their real icons. On first run, everything pinned to your Windows taskbar is imported automatically.
- Open apps get a small marker under their icon, and the app you're using gets a longer one in the accent color. Running apps that aren't pinned show up after your pinned ones.
- Clicking an icon launches the app if it's closed, switches to it if it's open, and minimizes it if it's already in front. Apps with several windows cycle through them.
- Right-click an icon for: Open new window, Close window, and Pin or Unpin.
- Right-click an empty spot on the bar for: Open config file, Reload config, and **Exit and restore Windows taskbar**.
- There's a clock on the right.
- The bar gets out of the way of full-screen games and videos.
- The Start button opens the Windows Start menu for now. The custom launcher comes in week 2.

## Download

Every push to `main` is built by GitHub Actions. Open the **Actions** tab, pick the latest "Windows build" run and download the **resobar-windows-x64** artifact. Tagged versions (`v0.1.0`, …) also get a zip on the **Releases** page.

Unzip it anywhere and run `resobar.exe`.

## Build it yourself

You need Rust with the MSVC toolchain (`rustup default stable-msvc`) and the Visual Studio Build Tools "Desktop development with C++" workload. Then:

```powershell
cargo run --release
```

The first build downloads and compiles dependencies, which takes a few minutes. After that it's quick.

## Getting the Windows taskbar back

Every exit path restores the Windows taskbar exactly as you had it, including your auto-hide setting.

| Situation | What happens |
|---|---|
| Right-click the bar, then **Exit and restore Windows taskbar** | Clean exit. |
| **Ctrl+Alt+Shift+T** | Same as above. Works even if the bar is frozen or off-screen. |
| The bar crashes | A small watchdog process (a second copy of the exe, started automatically) notices and restores the taskbar. |
| Something unexpected | Run `resobar.exe --restore` from a terminal in its folder. |

## Settings

The settings file is `%APPDATA%\Resobar\config.toml`. Right-click the bar and choose **Open config file**, edit it, save, then choose **Reload config**.

```toml
icon_size = 46          # 32–72
corner = 0.3            # 0.0 square, 0.3 rounded, 0.5 circle
accent = "#F5A524"
bar_color = "#0E121E"
clock_24h = false

[[pinned]]
name = "Steam"
path = 'C:\Program Files (x86)\Steam\steam.exe'

[[pinned]]
name = "Envelop"
path = 'C:\Path\To\Envelop.exe'
icon = 'C:\Users\you\icons\envelop.svg'   # optional custom SVG/PNG icon
tint = "#72DE90"                          # optional recolor for single-color SVGs
```

`path` is how the bar recognizes an app's windows, so it must point at the app's real .exe. Use `launch` if the app should start through a shortcut or a `shell:AppsFolder\<AppID>` link instead.

## Known limits in v0.1

These are planned for the coming weeks:

- **Microsoft Store apps** (Xbox, Microsoft Store, Settings) run inside a shared host process, so their open windows all group under one "ApplicationFrameHost" button with a generic icon. Week 2 fixes this by grouping on each app's ID.
- The bar is on the **primary monitor only**. Taskbars on other monitors stay as Windows' own.
- **Right-click menus** are plain Windows menus for now. Styled ones come with the launcher.
- The **window list is checked 4 times a second**. Event hooks replace that polling later.
- **System tray, network, volume, the launcher and appearance settings** are weeks 2–5.

## Layout

```
ui/bar.slint        the bar's look
src/app.rs          startup, update loop, clicks, menus, shutdown
src/config.rs       config.toml
src/win/shell.rs    hiding/restoring the Windows taskbar, app-bar docking
src/win/apps.rs     finding windows, launching, switching, closing
src/win/icons.rs    pulling high-res icons out of .exe files
src/win/pins.rs     importing your Windows taskbar pins on first run
src/win/menu.rs     right-click menus
src/win/hotkey.rs   Ctrl+Alt+Shift+T
src/win/watchdog.rs crash safety net
icons/             your Envelop, Narraloom and Gantry icons (use with `icon` + `tint`)
```
