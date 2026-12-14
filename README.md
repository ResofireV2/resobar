# Resobar — v0.4 (stage 3: tray, appearance, network and volume)

A replacement for the Windows taskbar, built with Rust and Slint.

**The bar**

- The bar docks to the bottom of your primary monitor and hides the Windows taskbar. It also reserves its strip of the screen, so maximized windows stop above it.
- Your Windows taskbar pins are imported in the same order, with their real icons. This includes Store apps.
- Open apps get a small marker under their icon, and the app you're using gets a longer one in the accent color. Store apps (Xbox, Microsoft Store and others) are recognized too. Running apps that aren't pinned show up after your pinned ones.
- Clicking an icon launches the app if it's closed, switches to it if it's open, and minimizes it if it's already in front. Apps with several windows cycle through them.
- Right-click an icon for: Open new window, Close window, and Pin or Unpin.
- Right-click an empty spot on the bar for the config options and **Exit and restore Windows taskbar**.
- The bar gets out of the way of full-screen games and videos.

**The right side**

- **System tray:** an up-arrow button with a count badge appears whenever apps are running in the tray (Steam, GOG Galaxy, Discord and others), and disappears when none are. Click it for the list. Click an app to open it, double-click it for the app's double-click action, or right-click it for the app's own menu (for example, to quit).
- **Network:** shows whether you're online. A yellow mark means you're connected without internet, and a red slash means you're disconnected. Click it to open Windows' network settings.
- **Volume:** the icon shows the current level. Scroll over it to change the volume, or click it for a slider with mute and a link to sound settings.
- **Clock:** the time and date.

**Appearance**

Open it by right-clicking an empty spot on the bar and choosing **Appearance…**, or with **Settings** in the launcher. Every change applies immediately and is saved.

- **Icons tab:** icon size (32–72 px), start icon (Spark, Constellation, Orbit, Bloom, Compass, Bolt), icon shape (rounded, circle, square, hexagon, leaf; the Start button and the launcher follow it too), and icon style (Color, Mono for white silhouettes, or Accent).
- **Colors tab:** bar color and accent, each with 12 presets plus **Custom…**, which opens the Windows color picker. **Match wallpaper** takes both colors from your desktop wallpaper and updates them when the wallpaper changes.
- **Open config file** for anything advanced, and **Exit Resobar**.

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
shape = "rounded"       # rounded, circle, square, hexagon, leaf
icon_style = "color"    # color, mono, accent
start_icon = "spark"    # spark, constellation, orbit, bloom, compass, bolt
match_wallpaper = false
accent = "#F5A524"
bar_color = "#0E121E"
clock_24h = false
windows_key = true      # the Windows key opens Resobar's launcher
system_tray = true      # Resobar shows apps' tray icons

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

## Known limits and safety switches

- The bar is on the **primary monitor only**. Taskbars on other monitors stay as Windows' own.
- **System tray:** Resobar receives every app's tray icon and passes each message on to Windows' own (hidden) tray, so Windows always has the full set. When Resobar exits, Windows' tray carries on as if nothing happened. If an app's tray icon ever misbehaves, set `system_tray = false` in config.toml and restart Resobar.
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
ui/appearance.slint  the Appearance window
ui/volume.slint      the volume popup
ui/traypopup.slint   the system tray list
ui/controls.slint    sliders, toggles, color dots
ui/common.slint      shared pieces (app icons, search box)
src/app.rs           startup, the bar, launcher, menus, shutdown
src/config.rs        config.toml
src/style.rs         start icons, shapes, palettes, wallpaper colors
src/traydata.rs      decoding apps' tray icon messages (with tests)
src/win/shell.rs     hiding/restoring the Windows taskbar, app-bar docking
src/win/apps.rs      finding windows (incl. Store apps), launching, switching
src/win/catalog.rs   the list of every installed app
src/win/icons.rs     high-res icons from apps and shortcuts
src/win/pins.rs      importing your Windows taskbar pins
src/win/popup.rs     placing popups, focus, click-away closing
src/win/keyhook.rs   the Windows key
src/win/hotkey.rs    Ctrl+Alt+Shift+T
src/win/watchdog.rs  crash safety net
src/win/audio.rs     speaker volume and mute
src/win/network.rs   online / offline
src/win/wallpaper.rs reading the desktop wallpaper
src/win/colorpick.rs the Windows color picker
src/win/tray.rs      hosting the system tray
icons/               your Envelop, Narraloom and Gantry icons (use with `icon` + `tint`)
```
