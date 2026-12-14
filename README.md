# Resobar — v0.2.2 (stage 2: the launcher)

A replacement for the Windows taskbar, built with Rust and Slint.

**The bar**

- The bar docks to the bottom of your primary monitor and hides the Windows taskbar. It also reserves its strip of the screen, so maximized windows stop above it.
- Your Windows taskbar pins are imported in the same order, with their real icons. This includes Store apps.
- Open apps get a small marker under their icon, and the app you're using gets a longer one in the accent color. Store apps (Xbox, Microsoft Store and others) are recognized too. Running apps that aren't pinned show up after your pinned ones.
- Clicking an icon launches the app if it's closed, switches to it if it's open, and minimizes it if it's already in front. Apps with several windows cycle through them.
- Right-click an icon for: Open new window, Close window, and Pin or Unpin.
- Right-click an empty spot on the bar for the config options and **Exit and restore Windows taskbar**.
- The bar gets out of the way of full-screen games and videos.

**The launcher**

- Click the Start button, or tap the **Windows key**, to open the launcher. Windows-key shortcuts like Win+E and Win+Shift+S still work as usual.
- Start typing to search every installed app, programs and Store apps alike. Use ↑/↓ to choose a result, Enter to launch it, and Esc to close the launcher.
- The launcher shows the apps pinned to your **Windows Start menu**, in the same order, until you type. Right-click any app to pin it to, or unpin it from, the launcher or the taskbar. Once you change the launcher's pins yourself, Resobar keeps its own list (`launcher_pinned` in config.toml). Delete that line to go back to following the Start menu.
- **All apps** opens a big grid of every installed app, with a filter box.
- Clicking anywhere else closes the launcher.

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
windows_key = true      # the Windows key opens Resobar's launcher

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

## Known limits in v0.2

These are planned for later stages:

- The bar is on the **primary monitor only**. Taskbars on other monitors stay as Windows' own.
- **System tray, network, volume, and appearance settings** (shapes, colors, wallpaper matching) are stage 3.
- **Choosing a custom icon per app** from inside Resobar is stage 4. For now, set `icon` in config.toml.
- The **window list is checked 4 times a second**. Event hooks replace that polling later.
- If the Windows key ever misbehaves, set `windows_key = false` in config.toml and restart Resobar. The Start button still opens the launcher.

## Layout

```
ui/main.slint        exports everything below
ui/bar.slint         the bar
ui/launcher.slint    the Start launcher
ui/allapps.slint     the All apps grid
ui/menu.slint        right-click menus
ui/common.slint      shared pieces (app icons, search box)
src/app.rs           startup, the bar, launcher, menus, shutdown
src/config.rs        config.toml
src/win/shell.rs     hiding/restoring the Windows taskbar, app-bar docking
src/win/apps.rs      finding windows (incl. Store apps), launching, switching
src/win/catalog.rs   the list of every installed app
src/win/icons.rs     high-res icons from apps and shortcuts
src/win/pins.rs      importing your Windows taskbar pins
src/win/popup.rs     placing popups, focus, click-away closing
src/win/keyhook.rs   the Windows key
src/win/hotkey.rs    Ctrl+Alt+Shift+T
src/win/watchdog.rs  crash safety net
icons/               your Envelop, Narraloom and Gantry icons (use with `icon` + `tint`)
```
