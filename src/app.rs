//! Startup, the update loop, click handling and shutdown.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel,
};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

use crate::config::{self, Config, Pinned};
use crate::win::{apps, hotkey, icons, menu, pins, shell, watchdog};
use crate::{AppItem, Bar};

/// The Windows taskbar's auto-hide state before we started, for restoring.
static PREV_STATE: AtomicU32 = AtomicU32::new(0);
static TOOK_OVER: AtomicBool = AtomicBool::new(false);

/// One button on the bar.
#[derive(Clone)]
struct Entry {
    /// Lower-cased .exe path (or shortcut path) used to group windows.
    key: String,
    name: String,
    pinned: Option<usize>,
    /// Open windows, most recently used first.
    windows: Vec<isize>,
}

struct State {
    cfg: Config,
    own: isize,
    entries: Vec<Entry>,
    /// Running-but-unpinned apps, in the order they first appeared.
    order: Vec<String>,
    /// Last foreground window that wasn't the bar itself.
    last_fg: isize,
    icons: HashMap<String, Option<Image>>,
    signature: Vec<(String, usize, bool)>,
    model: Rc<VecModel<AppItem>>,
}

pub fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--watchdog") => {
            let pid = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
            let prev = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
            watchdog::run(pid, prev);
            return;
        }
        Some("--restore") => {
            // Manual rescue: brings the Windows taskbar back (auto-hide off).
            shell::restore_windows_taskbar(0);
            return;
        }
        _ => {}
    }

    // Any crash from here on shows a message and is logged, instead of
    // vanishing silently (release builds have no console).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        report_error(&format!(
            "Resobar crashed and restored the Windows taskbar.\n\n{info}"
        ));
        default_hook(info);
    }));

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let cfg = Config::load_or_create(pins::import_windows_pins);
    let ui = Bar::new().unwrap_or_else(|e| fail(&format!("Couldn't create the bar window: {e}")));
    apply_style(&ui, &cfg);
    ui.show()
        .unwrap_or_else(|e| fail(&format!("Couldn't show the bar window: {e}")));

    // Emergency exit hotkey (works even if the bar is frozen).
    hotkey::spawn_emergency_exit(|| {
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    });

    // The native window only exists once the event loop is running, so the
    // take-over happens from inside the loop, as soon as the window is there.
    let running: Rc<RefCell<Vec<Timer>>> = Rc::new(RefCell::new(Vec::new()));
    let starter = Timer::default();
    {
        let weak = ui.as_weak();
        let running = running.clone();
        let cfg = RefCell::new(Some(cfg));
        let attempts = std::cell::Cell::new(0u32);
        starter.start(TimerMode::Repeated, Duration::from_millis(20), move || {
            let Some(ui) = weak.upgrade() else { return };
            if !running.borrow().is_empty() {
                return; // already started
            }
            match window_handle(&ui) {
                Some(own) => {
                    if let Some(cfg) = cfg.borrow_mut().take() {
                        *running.borrow_mut() = start(&ui, own, cfg);
                    }
                }
                None => {
                    attempts.set(attempts.get() + 1);
                    if attempts.get() > 250 {
                        report_error("Resobar couldn't get its window from Windows after 5 seconds, so it's closing. The Windows taskbar was not changed.");
                        let _ = slint::quit_event_loop();
                    }
                }
            }
        });
    }

    let _ = slint::run_event_loop_until_quit();
    drop(starter);
    running.borrow_mut().clear();
    restore();
}

/// Takes over from the Windows taskbar and starts everything. Returns the
/// timers, which must stay alive while the bar runs.
fn start(ui: &Bar, own: isize, cfg: Config) -> Vec<Timer> {
    // From here on, every way out restores the Windows taskbar.
    PREV_STATE.store(shell::hide_windows_taskbar(), Ordering::SeqCst);
    TOOK_OVER.store(true, Ordering::SeqCst);
    watchdog::spawn(PREV_STATE.load(Ordering::SeqCst));
    shell::become_appbar(HWND(own as *mut _), bar_height(&cfg));

    let model = Rc::new(VecModel::<AppItem>::default());
    ui.set_apps(ModelRc::from(model.clone()));
    let state = Rc::new(RefCell::new(State {
        cfg,
        own,
        entries: Vec::new(),
        order: Vec::new(),
        last_fg: 0,
        icons: HashMap::new(),
        signature: Vec::new(),
        model,
    }));
    refresh(&state);

    // Window list: poll a few times a second. (Event hooks replace this later.)
    let poll = Timer::default();
    {
        let state = state.clone();
        poll.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            refresh(&state)
        });
    }

    // Clock.
    let clock = Timer::default();
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let tick = move || {
            if let Some(ui) = weak.upgrade() {
                let now = chrono::Local::now();
                let fmt = if state.borrow().cfg.clock_24h {
                    "%H:%M"
                } else {
                    "%-I:%M %p"
                };
                ui.set_time_text(now.format(fmt).to_string().into());
                ui.set_date_text(now.format("%a, %b %-d").to_string().into());
            }
        };
        tick();
        clock.start(TimerMode::Repeated, Duration::from_secs(1), tick);
    }

    // Safety net in case Explorer shows its taskbar again without telling us.
    let guard = Timer::default();
    guard.start(
        TimerMode::Repeated,
        Duration::from_secs(2),
        shell::keep_windows_taskbar_hidden,
    );

    // Clicks.
    {
        let state = state.clone();
        ui.on_app_clicked(move |i| {
            on_click(&state, i as usize);
            let state = state.clone();
            Timer::single_shot(Duration::from_millis(60), move || refresh(&state));
        });
    }
    {
        let state = state.clone();
        ui.on_app_menu(move |i| on_app_menu(&state, i as usize));
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_bar_menu(move || {
            if let Some(ui) = weak.upgrade() {
                on_bar_menu(&ui, &state);
            }
        });
    }
    ui.on_start_clicked(apps::open_windows_start);

    vec![poll, clock, guard]
}

/// Shows an error box and appends it to %APPDATA%\Resobar\resobar.log.
fn report_error(message: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(config::dir());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(config::dir().join("resobar.log"))
    {
        let _ = writeln!(
            f,
            "[{}] {message}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        );
    }
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("Resobar"),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn fail(message: &str) -> ! {
    report_error(message);
    std::process::exit(1);
}

/// Undo everything, in reverse order. Safe to call more than once.
fn restore() {
    if TOOK_OVER.swap(false, Ordering::SeqCst) {
        shell::release_appbar();
        shell::restore_windows_taskbar(PREV_STATE.load(Ordering::SeqCst));
    }
}

/// The bar's native window handle, once Windows has created it.
fn window_handle(ui: &Bar) -> Option<isize> {
    let handle = ui.window().window_handle();
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Bar height in logical pixels: tile + room for the indicator.
fn bar_height(cfg: &Config) -> f32 {
    cfg.icon_size + 14.0 + 16.0
}

fn apply_style(ui: &Bar, cfg: &Config) {
    ui.set_icon_size(cfg.icon_size);
    ui.set_corner(cfg.corner);
    ui.set_accent(config::color(
        &cfg.accent,
        slint::Color::from_rgb_u8(0xF5, 0xA5, 0x24),
    ));
    ui.set_bar_color(config::color(
        &cfg.bar_color,
        slint::Color::from_rgb_u8(0x0E, 0x12, 0x1E),
    ));
}

/// Rebuilds the button list from the open windows. Only touches the UI if
/// something actually changed.
fn refresh(state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    let windows = apps::list_windows(st.own);
    let fg = apps::foreground();
    if fg != 0 && fg != st.own {
        st.last_fg = fg;
    }

    let mut groups: HashMap<String, Vec<isize>> = HashMap::new();
    let mut seen_order: Vec<String> = Vec::new();
    for w in windows {
        if !groups.contains_key(&w.exe) {
            seen_order.push(w.exe.clone());
        }
        groups.entry(w.exe).or_default().push(w.hwnd);
    }

    let mut entries = Vec::new();
    for (i, p) in st.cfg.pinned.iter().enumerate() {
        let key = p.path.to_lowercase();
        let windows = groups.remove(&key).unwrap_or_default();
        entries.push(Entry {
            key,
            name: p.name.clone(),
            pinned: Some(i),
            windows,
        });
    }

    // Unpinned running apps keep their position instead of jumping around.
    st.order.retain(|k| groups.contains_key(k));
    for k in seen_order {
        if groups.contains_key(&k) && !st.order.contains(&k) {
            st.order.push(k);
        }
    }
    for key in st.order.clone() {
        if let Some(windows) = groups.remove(&key) {
            entries.push(Entry {
                name: display_name(&key),
                key,
                pinned: None,
                windows,
            });
        }
    }

    let focus = st.last_fg;
    let signature: Vec<(String, usize, bool)> = entries
        .iter()
        .map(|e| (e.key.clone(), e.windows.len(), e.windows.contains(&focus)))
        .collect();
    st.entries = entries;
    if signature == st.signature {
        return;
    }
    st.signature = signature;

    let items: Vec<AppItem> = st
        .entries
        .clone()
        .iter()
        .map(|e| {
            let pinned = e.pinned.map(|i| st.cfg.pinned[i].clone());
            let icon = icon_for(&mut st.icons, &e.key, pinned.as_ref());
            let tint = pinned.as_ref().and_then(|p| p.tint.clone());
            AppItem {
                name: e.name.clone().into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                has_tint: tint.is_some(),
                tint: tint
                    .map(|t| config::color(&t, slint::Color::from_rgb_u8(255, 255, 255)))
                    .unwrap_or_default(),
                letter: e
                    .name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_default()
                    .into(),
                running: !e.windows.is_empty(),
                focused: e.windows.contains(&focus),
            }
        })
        .collect();
    st.model.set_vec(items);
}

fn icon_for(
    cache: &mut HashMap<String, Option<Image>>,
    key: &str,
    pinned: Option<&Pinned>,
) -> Option<Image> {
    let custom = pinned.and_then(|p| p.icon.clone());
    let cache_key = custom.clone().unwrap_or_else(|| key.to_string());
    cache
        .entry(cache_key)
        .or_insert_with(|| {
            if let Some(path) = custom {
                return Image::load_from_path(Path::new(&path)).ok();
            }
            // Prefer the shortcut's icon if one was pinned (it may differ from the .exe's).
            let source = pinned
                .and_then(|p| p.launch.clone())
                .unwrap_or_else(|| key.to_string());
            icons::icon_for_file(&source).map(|px| {
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                    &px.rgba, px.width, px.height,
                );
                Image::from_rgba8(buf)
            })
        })
        .clone()
}

/// "c:\program files\foo\bar-app.exe" -> "Bar-app"
fn display_name(exe: &str) -> String {
    let stem = Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => exe.to_string(),
    }
}

fn on_click(state: &Rc<RefCell<State>>, i: usize) {
    let (entry, cfg_entry, focus) = {
        let st = state.borrow();
        let Some(e) = st.entries.get(i).cloned() else {
            return;
        };
        let p = e.pinned.map(|i| st.cfg.pinned[i].clone());
        (e, p, st.last_fg)
    };

    if entry.windows.is_empty() {
        launch_entry(&entry, cfg_entry.as_ref());
        return;
    }
    if entry.windows.len() == 1 {
        let w = entry.windows[0];
        if w == focus && !apps::is_minimized(w) {
            apps::minimize(w);
        } else {
            apps::activate(w);
        }
        return;
    }
    // Several windows: cycle through them, starting with the most recent.
    if entry.windows.contains(&focus) {
        apps::activate(*entry.windows.last().unwrap());
    } else {
        apps::activate(entry.windows[0]);
    }
}

fn launch_entry(entry: &Entry, pinned: Option<&Pinned>) {
    match pinned {
        Some(p) => apps::launch(p.launch.as_deref().unwrap_or(&p.path), p.args.as_deref()),
        None => apps::launch(&entry.key, None),
    }
}

fn on_app_menu(state: &Rc<RefCell<State>>, i: usize) {
    use menu::Entry::*;
    const NEW: u32 = 1;
    const CLOSE: u32 = 2;
    const PIN: u32 = 3;
    const UNPIN: u32 = 4;

    let (entry, cfg_entry, own) = {
        let st = state.borrow();
        let Some(e) = st.entries.get(i).cloned() else {
            return;
        };
        let p = e.pinned.map(|i| st.cfg.pinned[i].clone());
        (e, p, st.own)
    };
    let close_label = if entry.windows.len() > 1 {
        "Close all windows"
    } else {
        "Close window"
    };
    let mut items = vec![
        Disabled(&entry.name),
        Separator,
        Item(NEW, "Open new window"),
    ];
    if !entry.windows.is_empty() {
        items.push(Item(CLOSE, close_label));
    }
    items.push(Separator);
    items.push(if entry.pinned.is_some() {
        Item(UNPIN, "Unpin from taskbar")
    } else {
        Item(PIN, "Pin to taskbar")
    });

    match menu::show(own, &items) {
        Some(NEW) => launch_entry(&entry, cfg_entry.as_ref()),
        Some(CLOSE) => entry.windows.iter().for_each(|w| apps::close(*w)),
        Some(PIN) => {
            let mut st = state.borrow_mut();
            st.cfg.pinned.push(Pinned {
                name: entry.name.clone(),
                path: entry.key.clone(),
                launch: None,
                args: None,
                icon: None,
                tint: None,
            });
            st.cfg.save();
            st.signature.clear();
        }
        Some(UNPIN) => {
            let mut st = state.borrow_mut();
            if let Some(idx) = entry.pinned {
                st.cfg.pinned.remove(idx);
                st.cfg.save();
                st.signature.clear();
            }
        }
        _ => {}
    }
    refresh(state);
}

fn on_bar_menu(ui: &Bar, state: &Rc<RefCell<State>>) {
    use menu::Entry::*;
    const OPEN_CONFIG: u32 = 10;
    const RELOAD: u32 = 11;
    const EXIT: u32 = 12;
    const REIMPORT: u32 = 13;

    let own = state.borrow().own;
    let items = [
        Item(OPEN_CONFIG, "Open config file"),
        Item(RELOAD, "Reload config"),
        Item(REIMPORT, "Re-import Windows taskbar pins"),
        Separator,
        Item(EXIT, "Exit and restore Windows taskbar"),
    ];
    match menu::show(own, &items) {
        Some(OPEN_CONFIG) => {
            let path = format!("\"{}\"", config::path().display());
            apps::launch("notepad.exe", Some(&path));
        }
        Some(RELOAD) => {
            let cfg = Config::load_or_create(Vec::new);
            apply_style(ui, &cfg);
            shell::set_bar_height(bar_height(&cfg));
            let mut st = state.borrow_mut();
            st.cfg = cfg;
            st.icons.clear();
            st.signature.clear();
            drop(st);
            refresh(state);
        }
        Some(REIMPORT) => {
            let fresh = pins::import_windows_pins();
            if !fresh.is_empty() {
                let mut st = state.borrow_mut();
                // Keep any custom icon/tint you'd already set for the same app.
                let old = std::mem::take(&mut st.cfg.pinned);
                st.cfg.pinned = fresh
                    .into_iter()
                    .map(|mut p| {
                        if let Some(o) = old.iter().find(|o| o.path.eq_ignore_ascii_case(&p.path)) {
                            p.icon = o.icon.clone();
                            p.tint = o.tint.clone();
                        }
                        p
                    })
                    .collect();
                st.cfg.save();
                st.icons.clear();
                st.signature.clear();
                drop(st);
                refresh(state);
            }
        }
        Some(EXIT) => {
            let _ = slint::quit_event_loop();
        }
        _ => {}
    }
}
