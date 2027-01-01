//! Startup, the bar's update loop, the launcher, menus, and shutdown.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{
    ComponentHandle, Image, ModelRc, PhysicalPosition, Rgba8Pixel, SharedPixelBuffer, Timer,
    TimerMode, VecModel,
};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

use crate::config::{self, Config, Pinned};
use crate::style;
use crate::win::catalog::AppEntry;
use crate::win::icons::IconPixels;
use crate::win::startpins::{self, StartPin};
use crate::win::{
    apps, audio, autostart, catalog, colorpick, hotkey, icons, keyhook, media, mousehook, network,
    pins, popup, shell, thumbs, tray, wallpaper, watchdog, winevents,
};
use crate::{
    AllApps, AppItem, Appearance, AudioApp, AudioDevice, Bar, IconPicker, LaunchItem, Launcher,
    MediaPopup, MenuItem, MenuWin, PickIcon, Swatch, Theme, ThemeCard, TipWin, TrayEntry,
    TrayPopup, VolumePopup, WinEntry, WindowList,
};

/// The Windows taskbar's auto-hide state before we started, for restoring.
static PREV_STATE: AtomicU32 = AtomicU32::new(0);
static TOOK_OVER: AtomicBool = AtomicBool::new(false);
/// Drawing with the GPU (needed for see-through windows, so for blur).
static GPU: AtomicBool = AtomicBool::new(false);
/// Whether Windows agreed not to power-throttle Resobar (for the diagnostics).
static UNTHROTTLED: AtomicBool = AtomicBool::new(false);
/// Start Resobar again after it closes (switching renderer for blur).
static RESTART: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The running app, reachable from callbacks that arrive from other threads
    /// (Windows key, emergency hotkey, app list loader) via invoke_from_event_loop.
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

fn with_app(f: impl FnOnce(&Rc<App>)) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) {
        f(&app);
    }
}

// ---------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------

/// One button on the bar.
#[derive(Clone)]
struct Entry {
    /// Lower-cased .exe path, shortcut path, or "shell:appsfolder\<id>".
    key: String,
    name: String,
    pinned: Option<usize>,
    /// Open windows, most recently used first.
    windows: Vec<isize>,
}

struct BarState {
    cfg: Config,
    entries: Vec<Entry>,
    /// Running-but-unpinned apps, in the order they first appeared.
    order: Vec<String>,
    /// Last foreground window that wasn't the bar itself.
    last_fg: isize,
    icons: HashMap<String, Option<Image>>,
    signature: Vec<(String, usize, bool)>,
    model: Rc<VecModel<AppItem>>,
}

/// An installed app, ready for the launcher.
struct CatalogApp {
    name: String,
    launch: String,
    exe: Option<String>,
    image: Option<Image>,
}

/// What to do with the chosen menu item id.
type MenuAction = Box<dyn FnOnce(i32)>;

#[derive(Clone, Copy, PartialEq)]
enum Popup {
    Launcher,
    AllApps,
    Menu,
    Volume,
    Tray,
    Media,
    Windows,
}

struct App {
    bar: Bar,
    launcher: Launcher,
    all: AllApps,
    menu: MenuWin,
    appearance: Appearance,
    volume: VolumePopup,
    tray_popup: TrayPopup,
    media: MediaPopup,
    picker: IconPicker,
    winlist: WindowList,
    tip: TipWin,
    own: Cell<isize>,
    launcher_hwnd: Cell<isize>,
    all_hwnd: Cell<isize>,
    menu_hwnd: Cell<isize>,
    appearance_hwnd: Cell<isize>,
    volume_hwnd: Cell<isize>,
    tray_hwnd: Cell<isize>,
    media_hwnd: Cell<isize>,
    picker_hwnd: Cell<isize>,
    winlist_hwnd: Cell<isize>,
    tip_hwnd: Cell<isize>,
    /// Tooltip waiting to show (after a short rest), and when one last hid:
    /// gliding from one item to the next shows the next at once.
    tip_timer: Timer,
    tip_hidden_at: Cell<Option<std::time::Instant>>,
    tip_showing: Cell<bool>,
    /// Resizing the launcher: which edge, and where the pointer and window
    /// were when it started.
    launcher_resize: RefCell<Option<ResizeStart>>,
    /// The app (bar entry key) the window list is showing, and its windows.
    winlist_for: RefCell<(String, Vec<isize>)>,
    /// Where the previews are lined up (bar coordinates).
    preview_anchor: Cell<f32>,
    /// Live thumbnails in the previews, one per window (None: minimized).
    thumbs: RefCell<Vec<Option<thumbs::Thumb>>>,
    /// The app icon under the pointer (-1: none), and hover timing.
    hover_tile: Cell<i32>,
    hover_timer: Timer,
    leave_timer: Timer,
    /// Windows asking for attention (flashing).
    attention: RefCell<std::collections::HashSet<isize>>,
    /// Main color of each app's own icon, by app name (lower case).
    app_colors: RefCell<HashMap<String, Option<slint::Color>>>,
    /// The app (name, program) the icon picker is choosing for.
    picker_for: RefCell<Option<(String, String)>>,
    /// The picker is searching Iconify.
    picker_online: Cell<bool>,
    /// Counts online searches, so a slow answer to an old one is ignored.
    online_gen: Cell<u64>,
    /// The last online results' SVGs, by id, kept until one is picked.
    online_found: RefCell<HashMap<String, String>>,
    /// Waits for a pause in typing before searching online.
    online_wait: Timer,
    /// Icon style + line color last applied, to know when to redraw icons.
    last_look: RefCell<String>,
    /// Commands for the media thread, once it's running.
    media_tx: RefCell<Option<std::sync::mpsc::Sender<media::Cmd>>>,
    /// What's playing, and when that was read (to move the progress bar along).
    media_now: RefCell<Option<(media::Snapshot, std::time::Instant)>>,
    media_tick: Timer,
    /// A refresh is already on its way (window events come in bursts).
    refresh_pending: Cell<bool>,
    /// Popups that just closed because focus went elsewhere, and when.
    click_away: RefCell<Option<(std::time::Instant, Vec<Popup>)>>,
    /// While the tray list is open: the app whose tray menu was opened from
    /// it. Its menu doesn't count as clicking away.
    tray_menu_pid: Cell<u32>,
    clock: Timer,
    /// The minute the clock shows, to catch up after sleep.
    clock_minute: Cell<i64>,
    /// Tray icon indices shown in the tray popup, in row order.
    shown_tray: RefCell<Vec<usize>>,
    appearance_tab: Cell<i32>,
    /// Mono / Accent versions of icons, by icon key and color.
    toned: RefCell<HashMap<(String, [u8; 3]), Image>>,
    last_tone: Cell<Option<[u8; 3]>>,
    /// Finishes an icon-size change once the slider stops moving.
    size_settle: Timer,
    /// Colors taken from the wallpaper (bar, accent), once worked out.
    wall_colors: Cell<Option<(slint::Color, slint::Color)>>,
    /// Debounces wallpaper change notices into one check.
    wall_check: Timer,
    wall_stamp: RefCell<
        Option<(
            std::path::PathBuf,
            std::time::SystemTime,
            Option<std::time::SystemTime>,
        )>,
    >,
    visible: RefCell<Vec<Popup>>,
    state: RefCell<BarState>,
    catalog: RefCell<Vec<CatalogApp>>,
    /// The volume panel's output devices (ids) and apps (session keys), by row.
    audio_ids: RefCell<Vec<String>>,
    /// Dock and auto-hide as last given to the shell.
    bar_mode: Cell<(bool, bool)>,
    /// How far the bar is shown (auto-hide), 0..1, and where it's sliding to.
    reveal: Cell<f32>,
    reveal_to: Cell<f32>,
    slide: Timer,
    hide_wait: Timer,
    audio_keys: RefCell<Vec<String>>,
    catalog_loaded: Cell<bool>,
    /// "shell:appsfolder\<id>" (lower-case) for every installed app.
    catalog_keys: RefCell<std::collections::HashSet<String>>,
    /// Apps pinned to the Windows Start menu (None until read, or if reading failed).
    start_pins: RefCell<Option<Vec<StartPin>>>,
    /// Catalog indices currently shown in the launcher's pinned grid / results / All apps.
    shown_pinned: RefCell<Vec<usize>>,
    shown_results: RefCell<Vec<usize>>,
    shown_all: RefCell<Vec<usize>>,
    selection: Cell<usize>,
    menu_action: RefCell<Option<MenuAction>>,
    /// Popup to give focus back to after its menu closes.
    menu_owner: Cell<Option<Popup>>,
    timers: RefCell<Vec<Timer>>,
}

// ---------------------------------------------------------------------------
// Startup and shutdown
// ---------------------------------------------------------------------------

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
            shell::restore_windows_taskbar(0);
            return;
        }
        _ => {}
    }

    // Any crash shows a message and is logged instead of vanishing silently.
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

    // Draw with the CPU by default. The bar and popups redraw rarely, and a GPU
    // renderer would hold a graphics context (tens of MB) for every window,
    // hidden or not. `renderer = "gpu"` in the config switches back.
    // Blur needs see-through windows, which only the GPU renderer draws.
    let gpu = cfg.renderer == "gpu" || cfg.blur != "off";
    GPU.store(gpu, Ordering::SeqCst);
    UNTHROTTLED.store(shell::opt_out_of_power_throttling(), Ordering::SeqCst);
    let renderer = if gpu { "femtovg" } else { "software" };
    if slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer.into())
        .select()
        .is_err()
    {
        let _ = slint::BackendSelector::new()
            .backend_name("winit".into())
            .select();
    }
    let bar = Bar::new().unwrap_or_else(|e| fail(&format!("Couldn't create the bar window: {e}")));
    let launcher =
        Launcher::new().unwrap_or_else(|e| fail(&format!("Couldn't create the launcher: {e}")));
    let all = AllApps::new().unwrap_or_else(|e| fail(&format!("Couldn't create All apps: {e}")));
    let menu = MenuWin::new().unwrap_or_else(|e| fail(&format!("Couldn't create the menu: {e}")));
    let appearance =
        Appearance::new().unwrap_or_else(|e| fail(&format!("Couldn't create Appearance: {e}")));
    let volume = VolumePopup::new()
        .unwrap_or_else(|e| fail(&format!("Couldn't create the volume popup: {e}")));
    let tray_popup =
        TrayPopup::new().unwrap_or_else(|e| fail(&format!("Couldn't create the tray popup: {e}")));
    let media_popup = MediaPopup::new()
        .unwrap_or_else(|e| fail(&format!("Couldn't create the media panel: {e}")));
    let picker = IconPicker::new()
        .unwrap_or_else(|e| fail(&format!("Couldn't create the icon picker: {e}")));
    let winlist = WindowList::new()
        .unwrap_or_else(|e| fail(&format!("Couldn't create the window list: {e}")));
    let tip = TipWin::new().unwrap_or_else(|e| fail(&format!("Couldn't create tooltips: {e}")));

    let app = Rc::new(App {
        bar,
        launcher,
        all,
        menu,
        appearance,
        volume,
        tray_popup,
        media: media_popup,
        picker,
        winlist,
        tip,
        own: Cell::new(0),
        launcher_hwnd: Cell::new(0),
        all_hwnd: Cell::new(0),
        menu_hwnd: Cell::new(0),
        appearance_hwnd: Cell::new(0),
        volume_hwnd: Cell::new(0),
        tray_hwnd: Cell::new(0),
        media_hwnd: Cell::new(0),
        picker_hwnd: Cell::new(0),
        winlist_hwnd: Cell::new(0),
        tip_hwnd: Cell::new(0),
        tip_timer: Timer::default(),
        tip_hidden_at: Cell::new(None),
        tip_showing: Cell::new(false),
        launcher_resize: RefCell::new(None),
        winlist_for: RefCell::new((String::new(), Vec::new())),
        preview_anchor: Cell::new(0.0),
        thumbs: RefCell::new(Vec::new()),
        hover_tile: Cell::new(-1),
        hover_timer: Timer::default(),
        leave_timer: Timer::default(),
        attention: RefCell::new(Default::default()),
        app_colors: RefCell::new(HashMap::new()),
        picker_for: RefCell::new(None),
        picker_online: Cell::new(false),
        online_gen: Cell::new(0),
        online_found: RefCell::new(HashMap::new()),
        online_wait: Timer::default(),
        last_look: RefCell::new(String::new()),
        media_tx: RefCell::new(None),
        media_now: RefCell::new(None),
        media_tick: Timer::default(),
        refresh_pending: Cell::new(false),
        click_away: RefCell::new(None),
        tray_menu_pid: Cell::new(0),
        clock: Timer::default(),
        clock_minute: Cell::new(-1),
        shown_tray: RefCell::new(Vec::new()),
        appearance_tab: Cell::new(0),
        toned: RefCell::new(HashMap::new()),
        last_tone: Cell::new(None),
        size_settle: Timer::default(),
        wall_colors: Cell::new(None),
        wall_check: Timer::default(),
        wall_stamp: RefCell::new(None),
        visible: RefCell::new(Vec::new()),
        state: RefCell::new(BarState {
            cfg,
            entries: Vec::new(),
            order: Vec::new(),
            last_fg: 0,
            icons: HashMap::new(),
            signature: Vec::new(),
            model: Rc::new(VecModel::default()),
        }),
        catalog: RefCell::new(Vec::new()),
        audio_ids: RefCell::new(Vec::new()),
        bar_mode: Cell::new((false, false)),
        reveal: Cell::new(1.0),
        reveal_to: Cell::new(1.0),
        slide: Timer::default(),
        hide_wait: Timer::default(),
        audio_keys: RefCell::new(Vec::new()),
        catalog_loaded: Cell::new(false),
        catalog_keys: RefCell::new(Default::default()),
        start_pins: RefCell::new(None),
        shown_pinned: RefCell::new(Vec::new()),
        shown_results: RefCell::new(Vec::new()),
        shown_all: RefCell::new(Vec::new()),
        selection: Cell::new(0),
        menu_action: RefCell::new(None),
        menu_owner: Cell::new(None),
        timers: RefCell::new(Vec::new()),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    app.apply_style();

    // Popups are created off-screen now so their windows exist; they're hidden
    // again as soon as Windows has made them.
    for w in [
        app.launcher.window(),
        app.all.window(),
        app.menu.window(),
        app.appearance.window(),
        app.volume.window(),
        app.tray_popup.window(),
        app.media.window(),
        app.picker.window(),
        app.winlist.window(),
        app.tip.window(),
    ] {
        w.set_position(PhysicalPosition::new(-32000, -32000));
    }
    app.bar
        .show()
        .unwrap_or_else(|e| fail(&format!("Couldn't show the bar window: {e}")));
    let _ = app.launcher.show();
    let _ = app.all.show();
    let _ = app.menu.show();
    let _ = app.appearance.show();
    let _ = app.volume.show();
    let _ = app.tray_popup.show();
    let _ = app.media.show();
    let _ = app.picker.show();
    let _ = app.winlist.show();
    let _ = app.tip.show();

    hotkey::spawn_emergency_exit(|| {
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    });

    // The native windows only exist once the event loop runs, so the take-over
    // happens from inside the loop as soon as they're there.
    let starter = Rc::new(Timer::default());
    {
        let attempts = Cell::new(0u32);
        let started = Cell::new(false);
        // Stops itself once the windows are found (it used to keep firing).
        let me = Rc::downgrade(&starter);
        starter.start(TimerMode::Repeated, Duration::from_millis(20), move || {
            if started.get() {
                if let Some(t) = me.upgrade() {
                    t.stop();
                }
                return;
            }
            let handles = with_app_ret(|a| {
                Some((
                    native(a.bar.window())?,
                    native(a.launcher.window())?,
                    native(a.all.window())?,
                    native(a.menu.window())?,
                    native(a.appearance.window())?,
                    native(a.volume.window())?,
                    native(a.tray_popup.window())?,
                    native(a.media.window())?,
                    native(a.picker.window())?,
                    native(a.winlist.window())?,
                    native(a.tip.window())?,
                ))
            });
            match handles.flatten() {
                Some((
                    bar,
                    launcher,
                    all,
                    menu,
                    appearance,
                    volume,
                    tray_popup,
                    media_popup,
                    picker,
                    winlist,
                    tip,
                )) => {
                    started.set(true);
                    with_app(|a| {
                        a.appearance_hwnd.set(appearance);
                        a.volume_hwnd.set(volume);
                        a.tray_hwnd.set(tray_popup);
                        a.media_hwnd.set(media_popup);
                        a.picker_hwnd.set(picker);
                        a.winlist_hwnd.set(winlist);
                        // The tooltip stays shown, parked off screen when idle,
                        // so showing it never steals focus.
                        a.tip_hwnd.set(tip);
                        popup::prepare_tip(tip, (0x2A, 0x30, 0x42));
                        popup::park(tip);
                        let _ = a.winlist.hide();
                        let _ = a.picker.hide();
                        let _ = a.appearance.hide();
                        let _ = a.volume.hide();
                        let _ = a.tray_popup.hide();
                        let _ = a.media.hide();
                        for h in [appearance, volume, tray_popup, media_popup, picker, winlist] {
                            popup::prepare(h, popup::border_color());
                        }
                        a.start(bar, launcher, all, menu);
                    });
                }
                None => {
                    attempts.set(attempts.get() + 1);
                    if attempts.get() > 250 {
                        report_error("Resobar couldn't get its windows from Windows after 5 seconds, so it's closing. The Windows taskbar was not changed.");
                        let _ = slint::quit_event_loop();
                    }
                }
            }
        });
    }

    let _ = slint::run_event_loop_until_quit();
    drop(starter);
    APP.with(|a| {
        if let Some(app) = a.borrow_mut().take() {
            app.timers.borrow_mut().clear();
        }
    });
    winevents::unhook();
    audio::unwatch();
    // Hand the tray back first, so apps re-adding icons reach Windows' tray.
    tray::stop();
    restore();
    tray::broadcast_taskbar_created();
    if RESTART.load(Ordering::SeqCst) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
    }
}

fn with_app_ret<T>(f: impl FnOnce(&Rc<App>) -> T) -> Option<T> {
    APP.with(|a| a.borrow().clone()).map(|app| f(&app))
}

/// Undo everything, in reverse order. Safe to call more than once.
fn restore() {
    if TOOK_OVER.swap(false, Ordering::SeqCst) {
        shell::release_appbar();
        shell::restore_windows_taskbar(PREV_STATE.load(Ordering::SeqCst));
        let _ = std::fs::remove_file(session_file());
    }
}

/// While Resobar runs, this file holds how the Windows taskbar was set before
/// (auto-hide or not). It's removed when the taskbar is handed back.
fn session_file() -> std::path::PathBuf {
    config::dir().join("taskbar-state")
}

/// The Windows taskbar's own setting to put back on exit. If the last run
/// never handed it back (ended from Task Manager, power cut), the taskbar is
/// still in Resobar's auto-hide, so the setting saved then is the real one.
fn remember_taskbar_state(now: u32) -> u32 {
    let saved = std::fs::read_to_string(session_file())
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    let state = saved.unwrap_or(now);
    let _ = std::fs::create_dir_all(config::dir());
    let _ = std::fs::write(session_file(), state.to_string());
    state
}

/// A window's native handle, once Windows has created it.
fn native(w: &slint::Window) -> Option<isize> {
    let handle = w.window_handle();
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
        _ => None,
    }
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

fn pixels_to_image(px: &IconPixels) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &px.rgba, px.width, px.height,
    ))
}

fn letter(name: &str) -> slint::SharedString {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default()
        .into()
}

impl App {
    fn start(self: &Rc<Self>, bar: isize, launcher: isize, all: isize, menu: isize) {
        self.own.set(bar);
        self.launcher_hwnd.set(launcher);
        self.all_hwnd.set(all);
        self.menu_hwnd.set(menu);
        let _ = self.launcher.hide();
        let _ = self.all.hide();
        let _ = self.menu.hide();
        for h in [launcher, all, menu] {
            popup::prepare(h, popup::border_color());
        }
        popup::set_deactivate_handler(|lost, gained| with_app(|a| a.on_deactivate(lost, gained)));

        // Take over from the Windows taskbar. From here on, every way out restores it.
        let now = shell::hide_windows_taskbar();
        PREV_STATE.store(remember_taskbar_state(now), Ordering::SeqCst);
        TOOK_OVER.store(true, Ordering::SeqCst);
        watchdog::spawn(PREV_STATE.load(Ordering::SeqCst));
        let height = bar_height(&self.state.borrow().cfg);
        shell::become_appbar(HWND(bar as *mut _), height);
        shell::on_bar_hover(|on| with_app(|a| a.bar_hover(on)));
        // After this layout pass, never in the middle of one.
        self.bar.on_dock_resized(|w| {
            let _ = slint::invoke_from_event_loop(move || shell::set_dock_width(w));
        });
        self.apply_bar_mode();

        self.fill_missing_app_ids();
        let model = self.state.borrow().model.clone();
        self.bar.set_apps(ModelRc::from(model));
        self.refresh();
        self.wire_callbacks();
        if self.state.borrow().cfg.media_player {
            self.start_media();
        }

        // Windows key.
        if self.state.borrow().cfg.windows_key {
            keyhook::spawn(|| {
                let _ = slint::invoke_from_event_loop(|| {
                    with_app(|a| {
                        a.click_away.borrow_mut().take();
                        a.toggle_launcher()
                    })
                });
            });
        }

        // Find installed apps and the Start menu's pins in the background.
        std::thread::spawn(|| {
            let apps = catalog::load();
            let start = startpins::read();
            let _ = slint::invoke_from_event_loop(move || with_app(|a| a.set_catalog(apps, start)));
        });

        let mut timers = Vec::new();
        // Windows tells us when windows open, close or change focus. The slow
        // poll is only a safety net for anything those events miss.
        winevents::hook(|| with_app(|a| a.refresh_soon()));
        let poll = Timer::default();
        poll.start(TimerMode::Repeated, Duration::from_secs(10), || {
            with_app(|a| a.refresh())
        });
        timers.push(poll);

        // The clock only changes once a minute, so it only wakes up then.
        self.tick_clock();

        // Docking, the clock after sleep and the display: Windows announces
        // these, so they're handled as they happen.
        shell::on_display_change(|| {
            with_app(|a| {
                shell::keep_docked();
                if a.clock_minute.get() != chrono::Local::now().timestamp() / 60 {
                    a.tick_clock();
                }
            })
        });

        // Volume: Windows reports changes. Network: Windows reports
        // connectivity changes too (a slow check only if it can't).
        audio::watch(|| with_app(|a| a.poll_volume()));
        audio::watch_lists(|| with_app(|a| a.audio_lists_changed()));
        self.bar
            .set_audio_kind(kind_name(audio::default_kind()).into());
        let net_tick = || with_app(|a| a.bar.set_net_state(network::state()));
        net_tick();
        if !network::watch(net_tick) {
            let net = Timer::default();
            net.start(TimerMode::Repeated, Duration::from_secs(60), net_tick);
            timers.push(net);
        }
        self.poll_volume();

        // One safety pass for everything that normally comes as an event:
        // Windows' own taskbar staying hidden, the bar staying docked, the
        // clock, and the tray (first in line for apps, no icons of closed apps).
        let tray_on = self.state.borrow().cfg.system_tray && tray::start(on_tray_change);
        let safety = Timer::default();
        safety.start(TimerMode::Repeated, Duration::from_secs(5), move || {
            shell::keep_windows_taskbar_hidden();
            shell::keep_docked();
            with_app(|a| {
                if a.clock_minute.get() != chrono::Local::now().timestamp() / 60 {
                    a.tick_clock();
                }
            });
            if tray_on {
                tray::keep_on_top();
                tray::prune();
            }
        });
        timers.push(safety);

        // System tray.
        if tray_on {
            // Apps that were busy at startup can miss the first request; ask
            // twice more while things settle. Icons already listed just update.
            for secs in [3, 10] {
                Timer::single_shot(Duration::from_secs(secs), || {
                    tray::keep_on_top();
                    tray::broadcast_taskbar_created();
                });
            }
        }

        // Wallpaper: Windows announces changes, and Resobar also hears when
        // Windows rewrites its copy of the wallpaper (slideshows, Spotlight).
        // Nothing checks on a timer.
        fn wallpaper_changed() {
            // Give Windows a moment to finish writing the new image; a burst
            // of notices becomes one check.
            with_app(|a| {
                a.wall_check
                    .start(TimerMode::SingleShot, Duration::from_millis(600), || {
                        with_app(|a| a.check_wallpaper())
                    });
            });
        }
        shell::on_wallpaper_change(wallpaper_changed);
        wallpaper::watch(wallpaper_changed);
        self.check_wallpaper();

        *self.timers.borrow_mut() = timers;
    }

    /// The colors in use: the wallpaper's when matching, else the chosen ones.
    fn colors(&self) -> (slint::Color, slint::Color) {
        let st = self.state.borrow();
        let cfg = &st.cfg;
        if cfg.match_wallpaper {
            if let Some((bar, accent)) = self.wall_colors.get() {
                return (bar, accent);
            }
        }
        (
            config::color(&cfg.bar_color, slint::Color::from_rgb_u8(0x0E, 0x12, 0x1E)),
            config::color(&cfg.accent, slint::Color::from_rgb_u8(0xF5, 0xA5, 0x24)),
        )
    }

    /// The color icons are tone-mapped to, for the Mono and Accent styles.
    fn tone_target(&self) -> Option<[u8; 3]> {
        let (_, accent) = self.colors();
        match self.state.borrow().cfg.icon_style.as_str() {
            "mono" => Some([0xB4, 0xBC, 0xCC]),
            "accent" => Some([accent.red(), accent.green(), accent.blue()]),
            _ => None,
        }
    }

    /// A tone-mapped copy of `img`, worked out once per icon and color.
    /// None if the image has no pixels to read (SVG).
    fn toned_icon(&self, key: &str, img: &Image, rgb: [u8; 3]) -> Option<Image> {
        let cache_key = (key.to_string(), rgb);
        if let Some(t) = self.toned.borrow().get(&cache_key) {
            return Some(t.clone());
        }
        let px = img.to_rgba8()?;
        let out = crate::tone::tone_map(px.as_bytes(), (rgb[0], rgb[1], rgb[2]));
        let toned = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
            &out,
            px.width(),
            px.height(),
        ));
        self.toned.borrow_mut().insert(cache_key, toned.clone());
        Some(toned)
    }

    fn apply_style(&self) {
        self.apply_colors();
        self.apply_bar_mode();
        // Icon style or color changed: recolor the icons everywhere.
        let target = self.tone_target();
        let look = {
            let st = self.state.borrow();
            format!("{target:?}|{}|{}", st.cfg.icon_style, st.cfg.line_color)
        };
        if self.last_tone.get() != target || *self.last_look.borrow() != look {
            self.last_tone.set(target);
            *self.last_look.borrow_mut() = look;
            self.toned.borrow_mut().clear();
            self.state.borrow_mut().signature.clear();
            self.refresh();
            if self.is_visible(Popup::Launcher) {
                self.fill_launcher();
            }
            if self.is_visible(Popup::AllApps) {
                let f = self.all.get_filter();
                self.fill_all_apps(&f);
            }
        }
    }

    fn apply_colors(&self) {
        let (bar_color, accent) = self.colors();
        // Popups take the bar's look: a light bar gets light popups with dark
        // text. The settings windows stay dark either way.
        let light = crate::themes::is_light(bar_color);
        let panel = if light {
            bar_color
        } else {
            lighten(bar_color, 0.035)
        };
        // Glass themes (blur, on the GPU renderer): popups go see-through
        // with the blur behind them, a touch more solid than the bar so text
        // stays easy to read.
        let glass = GPU.load(Ordering::SeqCst)
            && matches!(cfg_blur(&self.state.borrow().cfg), "light" | "strong");
        let popup_panel = if glass {
            let a = if cfg_blur(&self.state.borrow().cfg) == "strong" {
                0.62
            } else {
                0.78
            };
            panel.with_alpha(a)
        } else {
            panel
        };
        let settings_panel = if light {
            slint::Color::from_rgb_u8(0x18, 0x1B, 0x22)
        } else {
            panel
        };
        let st = self.state.borrow();
        let cfg = &st.cfg;
        // Icons are recolored in Rust (tone-mapped), not by the UI.
        let tint = slint::Color::from_argb_u8(0, 0, 0, 0);
        let shape: slint::SharedString = cfg.shape.clone().into();

        self.bar.set_icon_size(cfg.icon_size);
        self.bar.set_start_pos(start_pos_index(&cfg.start_position));
        self.bar.set_align_left(cfg.icon_align == "left");
        self.bar.set_shape(shape.clone());
        self.bar.set_icon_tint(tint);
        self.bar.set_accent(accent);
        self.bar.set_bar_color(bar_color);
        self.bar.set_light(crate::themes::is_light(bar_color));
        self.bar.set_tile_app_color(cfg.tile_color == "app");
        // Theme touches: one text color, two-color icons, indicators, clock, Start.
        let ink_override = opt_color(&cfg.ink);
        self.bar.set_has_ink_override(ink_override.is_some());
        self.bar.set_ink_override(ink_override.unwrap_or_default());
        let alt = opt_color(&cfg.line_color_alt);
        self.bar
            .set_has_alt_color(alt.is_some() && cfg.icon_style == "line");
        self.bar.set_alt_color(alt.unwrap_or_default());
        let focus = opt_color(&cfg.line_color_focus);
        self.bar
            .set_has_focus_color(focus.is_some() && cfg.icon_style == "line");
        self.bar.set_focus_color(focus.unwrap_or_default());
        let ind = opt_color(&cfg.indicator_color);
        self.bar.set_has_indicator_color(ind.is_some());
        self.bar.set_indicator_color(ind.unwrap_or_default());
        self.bar.set_indicator_glow(cfg.indicator_glow);
        let clock_color = opt_color(&cfg.clock_color);
        self.bar.set_has_clock_color(clock_color.is_some());
        self.bar.set_clock_color(clock_color.unwrap_or_default());
        self.bar.set_clock_date(cfg.clock_date);
        self.bar.set_clock_font(
            if cfg.clock_font.trim().is_empty() {
                "Segoe UI Variable Text".to_string()
            } else {
                cfg.clock_font.clone()
            }
            .into(),
        );
        self.bar.set_start_text(cfg.start_text.clone().into());
        self.bar.set_edge(
            match cfg.edge.as_str() {
                "glow" | "none" => cfg.edge.as_str(),
                _ => "default",
            }
            .into(),
        );
        self.bar.set_accent_ink(if crate::themes::is_light(accent) {
            slint::Color::from_rgb_u8(0x1A, 0x12, 0x06)
        } else {
            slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF)
        });
        self.bar
            .set_start_glyph(style::glyph(&cfg.start_icon, accent));
        self.bar.set_start_turn(style::start_turn(&cfg.start_icon));
        self.launcher.set_accent(accent);
        self.launcher.set_panel(popup_panel);
        self.launcher.set_shape(shape.clone());
        self.launcher.set_icon_tint(tint);
        self.all.set_accent(accent);
        self.all.set_panel(popup_panel);
        self.all.set_shape(shape);
        self.all.set_icon_tint(tint);
        self.menu.set_accent(accent);
        self.menu.set_panel(popup_panel);
        self.appearance.set_accent(accent);
        self.appearance.set_panel(settings_panel);
        self.volume.set_accent(accent);
        self.volume.set_panel(popup_panel);
        self.tray_popup.set_accent(accent);
        self.tray_popup.set_panel(popup_panel);
        self.media.set_accent(accent);
        self.media.set_panel(popup_panel);
        self.picker.set_accent(accent);
        self.picker.set_panel(settings_panel);
        self.winlist.set_accent(accent);
        self.winlist.set_panel(popup_panel);
        let line = line_color(cfg, accent);
        self.bar.set_line_color(line);
        self.bar.set_hover_effect(cfg.hover_effect.clone().into());
        self.bar.set_attention_color(config::color(
            &cfg.attention,
            slint::Color::from_rgb_u8(0xFF, 0x8A, 0x4C),
        ));
        self.launcher.set_line_color(line);
        self.all.set_line_color(line);
        self.picker.set_line_color(line);
        self.volume.set_line_color(line);

        // The popups' text, hover and tooltip colors.
        let rgb = slint::Color::from_rgb_u8;
        let (mut ink, mut ink2, mut soft, mut muted, wash, mut tip) = if light {
            (
                rgb(0x26, 0x27, 0x2C),
                rgb(0x3A, 0x3D, 0x45),
                rgb(0x5A, 0x5D, 0x66),
                rgb(0x76, 0x7A, 0x84),
                rgb(0, 0, 0),
                rgb(0xFF, 0xFF, 0xFF),
            )
        } else {
            (
                rgb(0xE8, 0xEC, 0xF5),
                rgb(0xC9, 0xD1, 0xE3),
                rgb(0xA4, 0xAD, 0xC2),
                rgb(0x8B, 0x94, 0xAA),
                rgb(0xFF, 0xFF, 0xFF),
                lighten(bar_color, 0.08),
            )
        };
        // A theme's one text color carries into the popups too.
        if let Some(c) = opt_color(&cfg.ink) {
            (ink, ink2, soft, muted) = (c, c, c.with_alpha(0.75), c.with_alpha(0.55));
        }
        if glass {
            tip = tip.with_alpha(0.8);
        }
        let accent_ink = if crate::themes::is_light(accent) {
            rgb(0x1A, 0x12, 0x06)
        } else {
            rgb(0xFF, 0xFF, 0xFF)
        };
        let app_fill = cfg.tile_color == "app";
        macro_rules! theme {
            ($($w:expr),*) => {$({
                let g = $w.global::<Theme>();
                g.set_ink(ink);
                g.set_ink_2(ink2);
                g.set_ink_soft(soft);
                g.set_ink_muted(muted);
                g.set_wash(wash);
                g.set_tip(tip);
                g.set_accent_ink(accent_ink);
                g.set_app_fill(app_fill);
            })*};
        }
        theme!(
            self.launcher,
            self.all,
            self.menu,
            self.volume,
            self.tray_popup,
            self.media,
            self.winlist,
            self.tip
        );

        // The thin edge Windows draws around each popup: the accent for a
        // theme with app-colored tiles, otherwise a quiet line.
        let edge = if app_fill {
            (accent.red(), accent.green(), accent.blue())
        } else if light {
            (0xD9, 0xD5, 0xCC)
        } else {
            (0x2A, 0x30, 0x42)
        };
        popup::set_border_color(edge);
        popup::set_glass(glass);
        shell::set_blur_on(self.tip_hwnd.get(), glass);
        for h in [
            self.launcher_hwnd.get(),
            self.all_hwnd.get(),
            self.menu_hwnd.get(),
            self.volume_hwnd.get(),
            self.tray_hwnd.get(),
            self.media_hwnd.get(),
            self.winlist_hwnd.get(),
        ] {
            if h != 0 {
                popup::set_border(h, edge);
                shell::set_blur_on(h, glass);
            }
        }
    }

    fn wire_callbacks(self: &Rc<Self>) {
        // Bar
        self.bar.on_app_clicked(|i| {
            with_app(|a| {
                a.hide_popups();
                a.on_click(i as usize);
            });
            Timer::single_shot(Duration::from_millis(60), || with_app(|a| a.refresh()));
        });
        self.bar
            .on_app_menu(|i| with_app(|a| a.bar_app_menu(i as usize)));
        self.bar.on_bar_menu(|| with_app(|a| a.bar_menu()));
        self.bar
            .on_start_clicked(|| with_app(|a| a.toggle_launcher()));
        self.bar
            .on_app_moved(|from, to| with_app(|a| a.move_app(from as usize, to as usize)));
        self.bar.on_clock_clicked(|| {
            with_app(|a| a.hide_popups());
            apps::launch("ms-actioncenter:", None);
        });
        shell::listen_shell(|code, h| with_app(|a| a.on_shell_event(code, h)));
        autostart::refresh_path();
        self.wire_window_list();

        // Launcher
        self.launcher
            .on_query_edited(|q| with_app(|a| a.search(&q)));
        self.launcher
            .on_move_selection(|d| with_app(|a| a.move_selection(d)));
        self.launcher.on_confirm(|| {
            with_app(|a| {
                let idx = a.shown_results.borrow().get(a.selection.get()).copied();
                if let Some(i) = idx {
                    a.launch_catalog(i);
                }
            })
        });
        self.launcher.on_activate_pinned(|i| {
            with_app(|a| {
                let idx = a.shown_pinned.borrow().get(i as usize).copied();
                if let Some(c) = idx {
                    a.launch_catalog(c);
                }
            })
        });
        self.launcher.on_activate_result(|i| {
            with_app(|a| {
                let idx = a.shown_results.borrow().get(i as usize).copied();
                if let Some(c) = idx {
                    a.launch_catalog(c);
                }
            })
        });
        self.launcher.on_pinned_menu(|i| {
            with_app(|a| {
                let idx = a.shown_pinned.borrow().get(i as usize).copied();
                if let Some(c) = idx {
                    a.catalog_menu(c, Popup::Launcher);
                }
            })
        });
        self.launcher.on_pinned_moved(|from, to| {
            with_app(|a| a.move_launcher_pin(from as usize, to as usize))
        });
        self.launcher.on_result_menu(|i| {
            with_app(|a| {
                let idx = a.shown_results.borrow().get(i as usize).copied();
                if let Some(c) = idx {
                    a.catalog_menu(c, Popup::Launcher);
                }
            })
        });
        self.launcher.on_dismiss(|| with_app(|a| a.hide_popups()));
        self.launcher
            .on_show_all(|| with_app(|a| a.open_all_apps()));
        self.launcher
            .on_open_settings(|| with_app(|a| a.open_appearance()));
        self.launcher.on_power_menu(|| with_app(|a| a.power_menu()));

        // All apps
        self.all
            .on_filter_edited(|f| with_app(|a| a.fill_all_apps(&f)));
        self.all.on_activate(|i| {
            with_app(|a| {
                let idx = a.shown_all.borrow().get(i as usize).copied();
                if let Some(c) = idx {
                    a.launch_catalog(c);
                }
            })
        });
        self.all.on_app_menu(|i| {
            with_app(|a| {
                let idx = a.shown_all.borrow().get(i as usize).copied();
                if let Some(c) = idx {
                    a.catalog_menu(c, Popup::AllApps);
                }
            })
        });
        self.all.on_dismiss(|| with_app(|a| a.hide_popups()));

        self.wire_appearance();
        self.wire_volume();
        self.wire_tray();
        self.wire_media();
        self.wire_picker();
        self.wire_launcher_resize();

        // Menu
        self.menu.on_chosen(|id| {
            with_app(|a| {
                let action = a.menu_action.borrow_mut().take();
                a.close_menu();
                if let Some(f) = action {
                    f(id);
                }
            })
        });
        self.menu.on_dismiss(|| with_app(|a| a.close_menu()));
    }

    // -----------------------------------------------------------------------
    // The bar
    // -----------------------------------------------------------------------

    /// Rebuilds the button list from the open windows. Only touches the UI if
    /// something actually changed.
    /// Refreshes shortly, once, however many window events arrive meanwhile.
    fn refresh_soon(&self) {
        if self.refresh_pending.replace(true) {
            return;
        }
        Timer::single_shot(Duration::from_millis(40), || {
            with_app(|a| {
                a.refresh_pending.set(false);
                a.refresh();
            })
        });
    }

    /// Shows the time and sets the next update for the start of the next minute.
    fn tick_clock(&self) {
        let now = chrono::Local::now();
        let (h24, secs, brackets) = {
            let c = &self.state.borrow().cfg;
            (c.clock_24h, c.clock_seconds, c.clock_brackets)
        };
        let fmt = match (h24, secs) {
            (true, false) => "%H:%M",
            (true, true) => "%H:%M:%S",
            (false, false) => "%-I:%M %p",
            (false, true) => "%-I:%M:%S %p",
        };
        let time = now.format(fmt).to_string();
        self.bar
            .set_time_text(if brackets { format!("[{time}]") } else { time }.into());
        self.bar
            .set_long_date_text(now.format("%A, %B %-d, %Y").to_string().into());
        self.bar
            .set_date_text(now.format("%a, %b %-d").to_string().into());
        self.clock_minute.set(now.timestamp() / 60);
        // Next update: the next second when seconds show, else the next minute.
        let wait = if secs {
            1_000u64.saturating_sub(now.timestamp_subsec_millis() as u64) + 10
        } else {
            let into_minute =
                now.timestamp_subsec_millis() as u64 + (now.timestamp() % 60) as u64 * 1000;
            60_000u64.saturating_sub(into_minute) + 30
        };
        self.clock
            .start(TimerMode::SingleShot, Duration::from_millis(wait), || {
                with_app(|a| a.tick_clock())
            });
    }

    fn refresh(&self) {
        let own = self.own.get();
        if own == 0 {
            return;
        }
        // Cheap, and catches Windows' taskbar reappearing the moment it does.
        shell::keep_windows_taskbar_hidden();
        let windows = apps::list_windows(own);
        let fg = apps::foreground();
        let ours = [
            own,
            self.launcher_hwnd.get(),
            self.all_hwnd.get(),
            self.menu_hwnd.get(),
            self.appearance_hwnd.get(),
            self.volume_hwnd.get(),
            self.tray_hwnd.get(),
            self.media_hwnd.get(),
            self.winlist_hwnd.get(),
        ];

        let target = self.tone_target();
        let mut guard = self.state.borrow_mut();
        let st = &mut *guard;
        if fg != 0 && !ours.contains(&fg) {
            st.last_fg = fg;
        }

        let pin_ids: Vec<PinId> = st.cfg.pinned.iter().map(PinId::of).collect();

        let mut pinned_windows: Vec<Vec<isize>> = vec![Vec::new(); st.cfg.pinned.len()];
        let mut groups: HashMap<String, Vec<isize>> = HashMap::new();
        let mut seen_order: Vec<String> = Vec::new();
        for w in windows {
            let app_key = w
                .aumid
                .as_ref()
                .map(|id| format!(r"shell:appsfolder\{}", id.to_lowercase()));
            if let Some(i) = match_pin(&pin_ids, &w.exe, app_key.as_deref(), w.aumid.as_deref()) {
                pinned_windows[i].push(w.hwnd);
                continue;
            }
            // Group by app ID where it identifies a real app: Store apps share a
            // host process, and web apps (PWAs) share their browser's program.
            let hosted =
                w.exe.ends_with(r"\applicationframehost.exe") || w.exe.contains(r"\windowsapps\");
            let key = match &app_key {
                Some(k) if hosted || self.catalog_keys.borrow().contains(k) => k.clone(),
                _ => w.exe.clone(),
            };
            if !groups.contains_key(&key) {
                seen_order.push(key.clone());
            }
            groups.entry(key).or_default().push(w.hwnd);
        }

        let mut entries = Vec::new();
        for (i, p) in st.cfg.pinned.iter().enumerate() {
            entries.push(Entry {
                key: p.path.to_lowercase(),
                name: p.name.clone(),
                pinned: Some(i),
                windows: std::mem::take(&mut pinned_windows[i]),
            });
        }
        st.order.retain(|k| groups.contains_key(k));
        for k in seen_order {
            if !st.order.contains(&k) {
                st.order.push(k);
            }
        }
        for key in st.order.clone() {
            if let Some(windows) = groups.remove(&key) {
                entries.push(Entry {
                    name: self.name_for(&key),
                    key,
                    pinned: None,
                    windows,
                });
            }
        }

        self.bar.set_pinned_count(st.cfg.pinned.len() as i32);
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

        let mut items = Vec::with_capacity(st.entries.len());
        for e in &st.entries {
            let pinned = e.pinned.map(|i| st.cfg.pinned[i].clone());
            let mut icon = icon_for(&mut st.icons, &e.key, pinned.as_ref());
            let mut tint = pinned
                .as_ref()
                .and_then(|p| p.tint.as_deref())
                .map(|t| config::color(t, slint::Color::from_rgb_u8(255, 255, 255)));
            if let (Some(rgb), None, Some(img)) = (target, tint, icon.as_ref()) {
                let key = pinned
                    .as_ref()
                    .and_then(|p| p.icon.clone())
                    .unwrap_or_else(|| e.key.clone());
                match self.toned_icon(&key, img, rgb) {
                    Some(t) => icon = Some(t),
                    // No pixels to work with (an SVG glyph): plain tint suits it.
                    None => tint = Some(slint::Color::from_rgb_u8(rgb[0], rgb[1], rgb[2])),
                }
            }
            let exe = pinned.as_ref().map(|p| p.path.as_str()).unwrap_or(&e.key);
            let attention = {
                let att = self.attention.borrow();
                e.windows.iter().any(|w| att.contains(w))
            };
            let own_icon = icon_for(&mut st.icons, &e.key, pinned.as_ref());
            let line_tint = self.line_tint(&st.cfg, &e.name, exe, own_icon.as_ref());
            let svg = online_icon(
                &st.cfg,
                &e.name,
                exe,
                line_tint.unwrap_or(self.bar.get_line_color()),
            );
            items.push(AppItem {
                has_svg: svg.is_some(),
                svg: svg.unwrap_or_default(),
                attention,
                has_line_tint: line_tint.is_some(),
                line_tint: line_tint.unwrap_or_default(),
                line: line_icon(&st.cfg, &e.name, exe).into(),
                name: e.name.clone().into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                has_tint: tint.is_some(),
                tint: tint.unwrap_or_default(),
                letter: letter(&e.name),
                running: !e.windows.is_empty(),
                focused: e.windows.contains(&focus),
            });
        }
        st.model.set_vec(items);
    }

    /// A friendly name for a running app that isn't pinned.
    fn name_for(&self, key: &str) -> String {
        let catalog = self.catalog.borrow();
        if let Some(c) = catalog.iter().find(|c| c.launch.eq_ignore_ascii_case(key)) {
            return c.name.clone();
        }
        // Only trust an .exe match if exactly one app uses that program
        // (game launchers are shared by every game installed through them).
        let mut by_exe = catalog.iter().filter(|c| c.exe.as_deref() == Some(key));
        if let (Some(c), None) = (by_exe.next(), by_exe.next()) {
            return c.name.clone();
        }
        if key.starts_with("shell:") {
            return "App".into();
        }
        let stem = Path::new(key)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut c = stem.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => key.to_string(),
        }
    }

    fn on_click(&self, i: usize) {
        self.hide_tip();
        let (entry, cfg_entry, focus) = {
            let st = self.state.borrow();
            let Some(e) = st.entries.get(i).cloned() else {
                return;
            };
            let p = e.pinned.and_then(|i| st.cfg.pinned.get(i).cloned());
            (e, p, st.last_fg)
        };
        if entry.windows.is_empty() {
            launch_entry(&entry, cfg_entry.as_ref());
            return;
        }
        if entry.windows.len() == 1 {
            self.hover_timer.stop();
            let w = entry.windows[0];
            if w == focus && !apps::is_minimized(w) {
                apps::minimize(w);
            } else {
                apps::activate(w);
            }
            return;
        }
        // Several windows: show their previews right away (a second click,
        // or a click while they're showing, puts them away).
        let same = self.winlist_for.borrow().0 == entry.key;
        if same && (self.is_visible(Popup::Windows) || self.just_clicked_away(Popup::Windows)) {
            self.click_away.borrow_mut().take();
            self.hide_popups();
            return;
        }
        let _ = focus;
        self.open_previews(i, false, self.bar.get_click_x());
    }

    fn bar_app_menu(self: &Rc<Self>, i: usize) {
        const NEW: i32 = 1;
        const CLOSE: i32 = 2;
        const PIN: i32 = 3;
        const UNPIN: i32 = 4;
        const ICON: i32 = 5;
        const COLOR: i32 = 6;
        const RESET_COLOR: i32 = 7;
        let (entry, cfg_entry) = {
            let st = self.state.borrow();
            let Some(e) = st.entries.get(i).cloned() else {
                return;
            };
            let p = e.pinned.and_then(|i| st.cfg.pinned.get(i).cloned());
            (e, p)
        };
        let mut items = vec![
            header(&entry.name),
            separator(),
            item(NEW, "Open new window"),
        ];
        if !entry.windows.is_empty() {
            items.push(item(
                CLOSE,
                if entry.windows.len() > 1 {
                    "Close all windows"
                } else {
                    "Close window"
                },
            ));
        }
        items.push(separator());
        let app_exe = cfg_entry
            .as_ref()
            .map(|p| p.path.clone())
            .unwrap_or(entry.key.clone());
        items.push(item(ICON, "Choose icon…"));
        if self.state.borrow().cfg.icon_style == "line" {
            items.push(item(COLOR, "Icon color…"));
            if self.has_line_tint(&entry.name, &app_exe) {
                items.push(item(RESET_COLOR, "Reset icon color"));
            }
        }
        items.push(if entry.pinned.is_some() {
            danger(UNPIN, "Unpin from taskbar")
        } else {
            item(PIN, "Pin to taskbar")
        });

        self.show_menu(items, None, move |id| {
            with_app(|a| {
                match id {
                    NEW => launch_entry(&entry, cfg_entry.as_ref()),
                    ICON => {
                        a.open_icon_picker(&entry.name, &app_exe);
                    }
                    COLOR => {
                        let icon = slint::Model::row_data(&a.bar.get_apps(), i).map(|it| it.icon);
                        a.pick_line_tint(&entry.name, &app_exe, icon);
                        return;
                    }
                    RESET_COLOR => {
                        a.set_line_tint(&entry.name, &app_exe, None);
                        return;
                    }
                    CLOSE => entry.windows.iter().for_each(|w| apps::close(*w)),
                    PIN => {
                        let launch = {
                            let c = a.catalog.borrow();
                            catalog_index_for(&c, &entry.name, None, &entry.key)
                                .map(|i| c[i].launch.clone())
                        };
                        let app_id = launch.as_deref().and_then(app_id_of_launch);
                        a.pin_to_taskbar(Pinned {
                            name: entry.name.clone(),
                            path: entry.key.clone(),
                            launch,
                            args: None,
                            icon: None,
                            tint: None,
                            app_id,
                        });
                    }
                    UNPIN => {
                        if let Some(idx) = entry.pinned {
                            a.unpin_from_taskbar(idx);
                        }
                    }
                    _ => {}
                }
                a.refresh();
            })
        });
    }

    fn bar_menu(self: &Rc<Self>) {
        const APPEARANCE: i32 = 15;
        const OPEN_CONFIG: i32 = 10;
        const RELOAD: i32 = 11;
        const REIMPORT: i32 = 13;
        const DIAG: i32 = 14;
        const EXIT: i32 = 12;
        const AUTOSTART: i32 = 16;
        const RESET_LAUNCHER: i32 = 17;
        let items = vec![
            item(APPEARANCE, "Appearance…"),
            MenuItem {
                id: AUTOSTART,
                label: "Start with Windows".into(),
                kind: if autostart::is_on() { "on" } else { "off" }.into(),
            },
            item(RESET_LAUNCHER, "Reset launcher size"),
            item(OPEN_CONFIG, "Open config file"),
            item(RELOAD, "Reload config"),
            item(REIMPORT, "Re-import Windows taskbar and Start pins"),
            item(DIAG, "Save diagnostics"),
            separator(),
            danger(EXIT, "Exit and restore Windows taskbar"),
        ];
        self.show_menu(items, None, |id| {
            with_app(|a| match id {
                AUTOSTART => autostart::set(!autostart::is_on()),
                RESET_LAUNCHER => {
                    let mut st = a.state.borrow_mut();
                    st.cfg.launcher_size = None;
                    st.cfg.save();
                }
                APPEARANCE => a.open_appearance(),
                OPEN_CONFIG => open_config_file(),
                RELOAD => {
                    let cfg = Config::load_or_create(Vec::new);
                    shell::set_bar_height(bar_height(&cfg));
                    {
                        let mut st = a.state.borrow_mut();
                        st.cfg = cfg;
                        st.icons.clear();
                        st.signature.clear();
                    }
                    a.toned.borrow_mut().clear();
                    a.app_colors.borrow_mut().clear();
                    a.last_tone.set(None);
                    a.apply_style();
                    a.tick_clock();
                    a.refresh();
                }
                REIMPORT => {
                    std::thread::spawn(|| {
                        let start = startpins::read();
                        let _ = slint::invoke_from_event_loop(move || {
                            with_app(|a| *a.start_pins.borrow_mut() = start)
                        });
                    });
                    let fresh = pins::import_windows_pins();
                    if !fresh.is_empty() {
                        {
                            let mut st = a.state.borrow_mut();
                            let old = std::mem::take(&mut st.cfg.pinned);
                            st.cfg.pinned = fresh
                                .into_iter()
                                .map(|mut p| {
                                    if let Some(o) =
                                        old.iter().find(|o| o.path.eq_ignore_ascii_case(&p.path))
                                    {
                                        p.icon = o.icon.clone();
                                        p.tint = o.tint.clone();
                                    }
                                    p
                                })
                                .collect();
                            st.cfg.save();
                            st.icons.clear();
                            st.signature.clear();
                        }
                        a.refresh();
                    }
                }
                DIAG => a.save_diagnostics(),
                EXIT => {
                    let _ = slint::quit_event_loop();
                }
                _ => {}
            })
        });
    }

    /// Writes what Resobar knows about pinned apps and open windows to
    /// %APPDATA%\Resobar\diagnostics.log, then opens it.
    fn save_diagnostics(&self) {
        use std::fmt::Write;
        let st = self.state.borrow();
        let pin_ids: Vec<PinId> = st.cfg.pinned.iter().map(PinId::of).collect();
        let mut out = format!(
            "Resobar {} diagnostics, {}\n\nPINNED\n",
            env!("CARGO_PKG_VERSION"),
            chrono::Local::now()
        );
        for (p, id) in st.cfg.pinned.iter().zip(&pin_ids) {
            let _ = writeln!(
                out,
                "{}\n    path:    {}\n    launch:  {}\n    package: {}\n    folder:  {}",
                p.name,
                p.path,
                p.launch.as_deref().unwrap_or("-"),
                id.family.as_deref().unwrap_or("-"),
                id.dir.as_deref().unwrap_or("-")
            );
        }
        let _ = writeln!(out, "\nOPEN WINDOWS");
        for w in apps::list_windows(self.own.get()) {
            let app_key = w
                .aumid
                .as_ref()
                .map(|id| format!(r"shell:appsfolder\{}", id.to_lowercase()));
            let hit = match_pin(&pin_ids, &w.exe, app_key.as_deref(), w.aumid.as_deref());
            let _ = writeln!(
                out,
                "{}\n    exe:     {}\n    app id:  {}\n    matched: {}",
                apps::window_title(w.hwnd),
                w.exe,
                w.aumid.as_deref().unwrap_or("-"),
                hit.map(|i| st.cfg.pinned[i].name.as_str())
                    .unwrap_or("(not pinned)")
            );
        }
        let _ = write!(
            out,
            "\nRESOURCES\nrenderer {}\npower throttling {}\n{}",
            if GPU.load(Ordering::SeqCst) {
                "gpu"
            } else {
                "software"
            },
            if UNTHROTTLED.load(Ordering::SeqCst) {
                "off"
            } else {
                "left to Windows"
            },
            shell::resource_report()
        );
        let _ = write!(out, "\nFRAMES AFTER HOVER\n{}", shell::frame_report());
        let _ = write!(out, "\nLAYOUT\n{}", shell::layout_report());
        let _ = write!(out, "\nTRAY\n{}", tray::report());
        let path = config::dir().join("diagnostics.log");
        let _ = std::fs::create_dir_all(config::dir());
        if std::fs::write(&path, out).is_ok() {
            apps::launch("notepad.exe", Some(&format!("\"{}\"", path.display())));
        }
    }

    /// Pins saved by older versions don't know their app ID; look it up once
    /// (from the shortcut or Start-menu entry) and save it.
    fn fill_missing_app_ids(&self) {
        let mut st = self.state.borrow_mut();
        let mut changed = false;
        for p in st.cfg.pinned.iter_mut().filter(|p| p.app_id.is_none()) {
            let source = p.launch.clone().unwrap_or_else(|| p.path.clone());
            let id = if source.to_lowercase().ends_with(".lnk") {
                pins::shortcut_app_id(&source)
            } else {
                app_id_of_launch(&source)
            };
            if id.is_some() {
                p.app_id = id;
                changed = true;
            }
        }
        if changed {
            st.cfg.save();
        }
    }

    fn pin_to_taskbar(&self, p: Pinned) {
        let mut st = self.state.borrow_mut();
        if !st
            .cfg
            .pinned
            .iter()
            .any(|o| o.path.eq_ignore_ascii_case(&p.path))
        {
            st.cfg.pinned.push(p);
            st.cfg.save();
            st.signature.clear();
        }
    }

    /// An icon was dragged from one place to another on the bar.
    fn move_app(&self, from: usize, to: usize) {
        {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let pinned = st.cfg.pinned.len();
            if from < pinned && to < pinned {
                let p = st.cfg.pinned.remove(from);
                st.cfg.pinned.insert(to, p);
                st.cfg.save();
            } else if from >= pinned && to >= pinned {
                // Running apps that aren't pinned: kept in memory only.
                let (Some(a), Some(b)) = (st.entries.get(from), st.entries.get(to)) else {
                    return;
                };
                let (a, b) = (a.key.clone(), b.key.clone());
                let (Some(fi), Some(ti)) = (
                    st.order.iter().position(|k| *k == a),
                    st.order.iter().position(|k| *k == b),
                ) else {
                    return;
                };
                let k = st.order.remove(fi);
                st.order.insert(ti, k);
            } else {
                return;
            }
            st.signature.clear();
        }
        self.refresh();
    }

    fn unpin_from_taskbar(&self, idx: usize) {
        let mut st = self.state.borrow_mut();
        if idx < st.cfg.pinned.len() {
            st.cfg.pinned.remove(idx);
            st.cfg.save();
            st.signature.clear();
        }
    }

    // -----------------------------------------------------------------------
    // App catalog
    // -----------------------------------------------------------------------

    fn set_catalog(&self, apps: Vec<AppEntry>, start: Option<Vec<StartPin>>) {
        *self.start_pins.borrow_mut() = start;
        *self.catalog.borrow_mut() = apps
            .into_iter()
            .map(|a| CatalogApp {
                image: a.icon.as_ref().map(pixels_to_image),
                name: a.name,
                launch: a.launch,
                exe: a.exe,
            })
            .collect();
        self.catalog_loaded.set(true);
        *self.catalog_keys.borrow_mut() = self
            .catalog
            .borrow()
            .iter()
            .map(|c| c.launch.to_lowercase())
            .collect();
        self.launcher.set_loading(false);
        self.all.set_loading(false);
        // Unpinned Store apps on the bar can now get proper names.
        self.state.borrow_mut().signature.clear();
        self.refresh();
        if self.is_visible(Popup::Launcher) {
            self.fill_launcher();
        }
        if self.is_visible(Popup::AllApps) {
            let f = self.all.get_filter();
            self.fill_all_apps(&f);
        }
    }

    fn launch_item(&self, c: &CatalogApp, selected: bool) -> LaunchItem {
        // A custom icon set on the app's taskbar pin shows here too.
        let custom = {
            let mut st = self.state.borrow_mut();
            let pin = st
                .cfg
                .pinned
                .iter()
                .find(|p| p.icon.is_some() && pin_is_app(p, c))
                .cloned();
            pin.and_then(|p| icon_for(&mut st.icons, &p.path, Some(&p)))
        };
        let image = custom.or_else(|| c.image.clone());
        let icon = match (self.tone_target(), &image) {
            (Some(rgb), Some(img)) => self.toned_icon(&c.launch, img, rgb).or(image.clone()),
            _ => image.clone(),
        };
        let exe = c.exe.as_deref().unwrap_or(&c.launch);
        let line_tint = self.line_tint(&self.state.borrow().cfg, &c.name, exe, image.as_ref());
        let svg = online_icon(
            &self.state.borrow().cfg,
            &c.name,
            exe,
            line_tint.unwrap_or(self.bar.get_line_color()),
        );
        LaunchItem {
            has_svg: svg.is_some(),
            svg: svg.unwrap_or_default(),
            has_line_tint: line_tint.is_some(),
            line_tint: line_tint.unwrap_or_default(),
            line: line_icon(&self.state.borrow().cfg, &c.name, exe).into(),
            name: c.name.clone().into(),
            has_icon: icon.is_some(),
            icon: icon.unwrap_or_default(),
            letter: letter(&c.name),
            selected,
        }
    }

    /// Catalog indices pinned in the launcher (defaults to the taskbar's pins).
    fn launcher_pin_indices(&self) -> Vec<usize> {
        let st = self.state.borrow();
        let catalog = self.catalog.borrow();
        match &st.cfg.launcher_pinned {
            Some(list) => list
                .iter()
                .filter_map(|l| {
                    catalog
                        .iter()
                        .position(|c| c.launch.eq_ignore_ascii_case(l))
                })
                .collect(),
            None => {
                let mut out = Vec::new();
                let mut add = |i: Option<usize>| {
                    if let Some(i) = i {
                        if !out.contains(&i) {
                            out.push(i);
                        }
                    }
                };
                match &*self.start_pins.borrow() {
                    // Same apps, same order as the Windows Start menu.
                    Some(start) => {
                        for pin in start {
                            add(match pin {
                                StartPin::AppId(id) => {
                                    let launch = format!(r"shell:AppsFolder\{id}");
                                    catalog
                                        .iter()
                                        .position(|c| c.launch.eq_ignore_ascii_case(&launch))
                                }
                                StartPin::Shortcut { name, exe } => catalog_index_for(
                                    &catalog,
                                    name,
                                    None,
                                    exe.as_deref().unwrap_or(""),
                                ),
                            });
                        }
                    }
                    // Couldn't read the Start menu: use the taskbar's pins instead.
                    None => {
                        for p in &st.cfg.pinned {
                            add(catalog_index_for(
                                &catalog,
                                &p.name,
                                p.launch.as_deref(),
                                &p.path,
                            ));
                        }
                    }
                }
                out
            }
        }
    }

    /// A pinned app was dragged to a new place in the launcher.
    fn move_launcher_pin(&self, from: usize, to: usize) {
        let mut list: Vec<String> = {
            let c = self.catalog.borrow();
            self.launcher_pin_indices()
                .iter()
                .map(|&i| c[i].launch.clone())
                .collect()
        };
        if from >= list.len() || to >= list.len() {
            return;
        }
        let item = list.remove(from);
        list.insert(to, item);
        {
            let mut st = self.state.borrow_mut();
            st.cfg.launcher_pinned = Some(list);
            st.cfg.save();
        }
        self.fill_launcher();
    }

    fn launch_catalog(&self, idx: usize) {
        let launch = self.catalog.borrow().get(idx).map(|c| c.launch.clone());
        self.hide_popups();
        if let Some(l) = launch {
            apps::launch(&l, None);
        }
    }

    /// Right-click menu for an app in the launcher or All apps.
    fn catalog_menu(self: &Rc<Self>, idx: usize, from: Popup) {
        const PIN_L: i32 = 1;
        const UNPIN_L: i32 = 2;
        const PIN_T: i32 = 3;
        const UNPIN_T: i32 = 4;
        const ICON: i32 = 5;
        const COLOR: i32 = 6;
        const RESET_COLOR: i32 = 7;
        let (name, launch, exe) = {
            let c = self.catalog.borrow();
            let Some(app) = c.get(idx) else { return };
            (app.name.clone(), app.launch.clone(), app.exe.clone())
        };
        let in_launcher = self.launcher_pin_indices().contains(&idx);
        // The taskbar pin (if any) that stands for this exact app.
        let taskbar_idx = {
            let st = self.state.borrow();
            let catalog = self.catalog.borrow();
            st.cfg.pinned.iter().position(|p| {
                catalog_index_for(&catalog, &p.name, p.launch.as_deref(), &p.path) == Some(idx)
            })
        };
        let mut items = vec![
            header(&name),
            separator(),
            if in_launcher {
                item(UNPIN_L, "Unpin from launcher")
            } else {
                item(PIN_L, "Pin to launcher")
            },
            if taskbar_idx.is_some() {
                item(UNPIN_T, "Unpin from taskbar")
            } else {
                item(PIN_T, "Pin to taskbar")
            },
            separator(),
            item(ICON, "Choose icon…"),
        ];
        if self.state.borrow().cfg.icon_style == "line" {
            items.push(item(COLOR, "Icon color…"));
            if self.has_line_tint(&name, exe.as_deref().unwrap_or(&launch)) {
                items.push(item(RESET_COLOR, "Reset icon color"));
            }
        }
        self.show_menu(items, Some(from), move |id| {
            with_app(|a| {
                match id {
                    PIN_L | UNPIN_L => {
                        let mut list: Vec<String> = {
                            let c = a.catalog.borrow();
                            a.launcher_pin_indices()
                                .iter()
                                .map(|&i| c[i].launch.clone())
                                .collect()
                        };
                        if id == PIN_L {
                            list.push(launch.clone());
                        } else {
                            list.retain(|l| !l.eq_ignore_ascii_case(&launch));
                        }
                        let mut st = a.state.borrow_mut();
                        st.cfg.launcher_pinned = Some(list);
                        st.cfg.save();
                    }
                    PIN_T => a.pin_to_taskbar(Pinned {
                        name: name.clone(),
                        path: exe.clone().unwrap_or_else(|| launch.clone()),
                        launch: Some(launch.clone()),
                        args: None,
                        icon: None,
                        tint: None,
                        app_id: app_id_of_launch(&launch),
                    }),
                    UNPIN_T => {
                        if let Some(i) = taskbar_idx {
                            a.unpin_from_taskbar(i);
                        }
                    }
                    ICON => {
                        a.open_icon_picker(&name, exe.as_deref().unwrap_or(&launch));
                        return;
                    }
                    COLOR => {
                        let icon = a.catalog.borrow().get(idx).and_then(|c| c.image.clone());
                        a.pick_line_tint(&name, exe.as_deref().unwrap_or(&launch), icon);
                        return;
                    }
                    RESET_COLOR => {
                        a.set_line_tint(&name, exe.as_deref().unwrap_or(&launch), None);
                        return;
                    }
                    _ => {}
                }
                a.refresh();
                if a.is_visible(Popup::Launcher) {
                    a.fill_launcher();
                }
            })
        });
    }

    // -----------------------------------------------------------------------
    // Launcher
    // -----------------------------------------------------------------------

    /// True if `p` closed a moment ago because you clicked away from it. A
    /// click on its own bar button does that first, and shouldn't reopen it.
    fn just_clicked_away(&self, p: Popup) -> bool {
        matches!(&*self.click_away.borrow(),
            Some((at, open)) if open.contains(&p) && at.elapsed() < Duration::from_millis(400))
    }

    fn toggle_launcher(self: &Rc<Self>) {
        if self.just_clicked_away(Popup::Launcher) {
            self.click_away.borrow_mut().take();
            return;
        }
        if self.is_visible(Popup::Launcher) {
            self.hide_popups();
        } else {
            self.open_launcher();
        }
    }

    fn open_launcher(self: &Rc<Self>) {
        self.reveal_now();
        if self.launcher_hwnd.get() == 0 {
            return;
        }
        self.hide_popups();
        self.launcher.set_query("".into());
        self.launcher.set_loading(!self.catalog_loaded.get());
        self.fill_launcher();

        let s = popup::scale(self.own.get());
        let bar = popup::window_rect(self.own.get());
        let (w, h) = self.launcher_size_px(s);
        let mon = popup::monitor_area();
        let (x, y) = if self.state.borrow().cfg.launcher_position == "center" {
            let work = popup::work_area();
            (
                work.left + (work.right - work.left - w) / 2,
                work.top + (work.bottom - work.top - h) / 2,
            )
        } else {
            // Line up with the Start button, wherever it sits, staying on screen.
            let start = bar.left + (self.bar.get_start_x() * s) as i32;
            let x = start
                .min(mon.right - w - (12.0 * s) as i32)
                .max(mon.left + (12.0 * s) as i32);
            (x, bar.top - h - (10.0 * s) as i32)
        };
        popup::place(self.launcher_hwnd.get(), x, y, w, h);
        let _ = self.launcher.show();
        popup::place(self.launcher_hwnd.get(), x, y, w, h);
        popup::focus(self.launcher_hwnd.get());
        self.launcher.invoke_focus_search();
        self.set_visible(Popup::Launcher, true);
        self.bar.set_launcher_open(true);
    }

    fn fill_launcher(&self) {
        let pins = self.launcher_pin_indices();
        let items: Vec<LaunchItem> = {
            let c = self.catalog.borrow();
            pins.iter()
                .map(|&i| self.launch_item(&c[i], false))
                .collect()
        };
        *self.shown_pinned.borrow_mut() = pins;
        self.launcher
            .set_pinned(ModelRc::new(VecModel::from(items)));
        let q = self.launcher.get_query();
        self.search(&q);
    }

    fn search(&self, query: &str) {
        let q = query.trim().to_lowercase();
        let mut hits: Vec<(u8, usize)> = Vec::new();
        if !q.is_empty() {
            let c = self.catalog.borrow();
            for (i, app) in c.iter().enumerate() {
                let n = app.name.to_lowercase();
                let rank = if n.starts_with(&q) {
                    0
                } else if n
                    .split(|ch: char| !ch.is_alphanumeric())
                    .any(|w| w.starts_with(&q))
                {
                    1
                } else if n.contains(&q) {
                    2
                } else {
                    continue;
                };
                hits.push((rank, i));
            }
        }
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        hits.truncate(6);
        *self.shown_results.borrow_mut() = hits.iter().map(|h| h.1).collect();
        self.selection.set(0);
        self.show_results();
    }

    fn show_results(&self) {
        let sel = self.selection.get();
        let items: Vec<LaunchItem> = {
            let c = self.catalog.borrow();
            self.shown_results
                .borrow()
                .iter()
                .enumerate()
                .map(|(n, &i)| self.launch_item(&c[i], n == sel))
                .collect()
        };
        self.launcher
            .set_results(ModelRc::new(VecModel::from(items)));
    }

    fn move_selection(&self, delta: i32) {
        let n = self.shown_results.borrow().len() as i32;
        if n == 0 {
            return;
        }
        let next = (self.selection.get() as i32 + delta).rem_euclid(n);
        self.selection.set(next as usize);
        self.show_results();
    }

    // -----------------------------------------------------------------------
    // All apps
    // -----------------------------------------------------------------------

    fn open_all_apps(self: &Rc<Self>) {
        self.hide_popups();
        self.all.set_filter("".into());
        self.all.set_loading(!self.catalog_loaded.get());
        self.fill_all_apps("");
        let s = popup::scale(self.own.get());
        let work = popup::work_area();
        let (w, h) = ((1000.0 * s) as i32, (720.0 * s) as i32);
        let w = w.min(work.right - work.left - 20);
        let h = h.min(work.bottom - work.top - 20);
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;
        popup::place(self.all_hwnd.get(), x, y, w, h);
        let _ = self.all.show();
        popup::place(self.all_hwnd.get(), x, y, w, h);
        popup::focus(self.all_hwnd.get());
        self.all.invoke_focus_search();
        self.set_visible(Popup::AllApps, true);
    }

    fn fill_all_apps(&self, filter: &str) {
        let f = filter.trim().to_lowercase();
        let idx: Vec<usize> = self
            .catalog
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, c)| f.is_empty() || c.name.to_lowercase().contains(&f))
            .map(|(i, _)| i)
            .collect();
        let items: Vec<LaunchItem> = {
            let c = self.catalog.borrow();
            idx.iter()
                .map(|&i| self.launch_item(&c[i], false))
                .collect()
        };
        *self.shown_all.borrow_mut() = idx;
        self.all.set_apps(ModelRc::new(VecModel::from(items)));
    }

    // -----------------------------------------------------------------------
    // Menus and popup visibility
    // -----------------------------------------------------------------------

    /// Shows a menu at the mouse pointer. `owner` is the popup it was opened
    /// from (it stays open), or None for the bar.
    fn show_menu(
        self: &Rc<Self>,
        items: Vec<MenuItem>,
        owner: Option<Popup>,
        action: impl FnOnce(i32) + 'static,
    ) {
        if self.menu_hwnd.get() == 0 {
            return;
        }
        if owner.is_none() {
            self.hide_popups();
            self.reveal_now();
        }
        let height_logical: f32 = 16.0
            + items
                .iter()
                .map(|i| match i.kind.as_str() {
                    "separator" => 9.0,
                    "header" => 30.0,
                    _ => 38.0,
                })
                .sum::<f32>();
        self.menu.set_items(ModelRc::new(VecModel::from(items)));
        *self.menu_action.borrow_mut() = Some(Box::new(action));
        self.menu_owner.set(owner);

        let s = popup::scale(self.own.get());
        let (w, h) = ((260.0 * s) as i32, (height_logical * s) as i32);
        let (cx, cy) = popup::cursor();
        let mon = popup::monitor_area();
        let x = cx.min(mon.right - w - 4).max(mon.left + 4);
        let y = if cy - h >= mon.top { cy - h } else { cy }.min(mon.bottom - h);
        popup::place(self.menu_hwnd.get(), x, y, w, h);
        let _ = self.menu.show();
        popup::place(self.menu_hwnd.get(), x, y, w, h);
        popup::focus(self.menu_hwnd.get());
        self.set_visible(Popup::Menu, true);
    }

    /// Lock, sign out, sleep, restart and shut down, from the launcher.
    fn power_menu(self: &Rc<Self>) {
        const LOCK: i32 = 1;
        const SIGN_OUT: i32 = 2;
        const SLEEP: i32 = 3;
        const RESTART: i32 = 4;
        const SHUT_DOWN: i32 = 5;
        let items = vec![
            item(LOCK, "Lock"),
            item(SIGN_OUT, "Sign out"),
            MenuItem {
                id: 0,
                label: "".into(),
                kind: "separator".into(),
            },
            item(SLEEP, "Sleep"),
            item(RESTART, "Restart"),
            item(SHUT_DOWN, "Shut down"),
        ];
        self.show_menu(items, Some(Popup::Launcher), |id| {
            with_app(|a| a.hide_popups());
            match id {
                LOCK => crate::win::power::lock(),
                SIGN_OUT => crate::win::power::sign_out(),
                SLEEP => crate::win::power::sleep(),
                RESTART => crate::win::power::restart(),
                SHUT_DOWN => crate::win::power::shut_down(),
                _ => {}
            }
        });
    }

    fn close_menu(&self) {
        if !self.is_visible(Popup::Menu) {
            return;
        }
        self.menu_action.borrow_mut().take();
        let _ = self.menu.hide();
        self.set_visible(Popup::Menu, false);
        // Give focus back to the launcher / All apps it came from.
        if let Some(owner) = self.menu_owner.take() {
            if self.is_visible(owner) {
                let h = if owner == Popup::Launcher {
                    self.launcher_hwnd.get()
                } else {
                    self.all_hwnd.get()
                };
                popup::focus(h);
            }
        }
    }

    fn hide_popups(&self) {
        self.menu_action.borrow_mut().take();
        self.menu_owner.set(None);
        let _ = self.menu.hide();
        let _ = self.launcher.hide();
        let _ = self.all.hide();
        let _ = self.volume.hide();
        let _ = self.tray_popup.hide();
        let _ = self.media.hide();
        let _ = self.winlist.hide();
        self.hide_tip();
        self.thumbs.borrow_mut().clear();
        self.hover_timer.stop();
        self.leave_timer.stop();
        self.media_tick.stop();
        self.tray_menu_pid.set(0);
        mousehook::stop();
        self.bar.set_media_open(false);
        self.bar.set_tray_open(false);
        self.visible.borrow_mut().clear();
        self.bar.set_launcher_open(false);
    }

    fn is_visible(&self, p: Popup) -> bool {
        self.visible.borrow().contains(&p)
    }

    fn set_visible(&self, p: Popup, on: bool) {
        if on {
            self.hide_tip();
        }
        let mut v = self.visible.borrow_mut();
        v.retain(|x| *x != p);
        if on {
            v.push(p);
        }
        let none = v.is_empty();
        drop(v);
        if none {
            mousehook::stop();
            self.schedule_hide();
        } else {
            mousehook::start(|x, y| with_app(|a| a.on_click_anywhere(x, y)));
        }
    }

    // -----------------------------------------------------------------------
    // Bar style: full width or floating dock, blur, auto-hide, magnify
    // -----------------------------------------------------------------------

    fn apply_bar_mode(&self) {
        let (dock, auto_hide, magnify, blur) = {
            let c = &self.state.borrow().cfg;
            (
                c.bar_style == "dock",
                c.auto_hide,
                c.magnify,
                c.blur.clone(),
            )
        };
        let gpu = GPU.load(Ordering::SeqCst);
        let glass = match (gpu, blur.as_str()) {
            (true, "light") => 0.55,
            (true, "strong") => 0.3,
            _ => 1.0,
        };
        self.bar.set_dock(dock);
        self.bar.set_magnify(magnify);
        self.bar.set_glass(glass);
        self.bar.set_dock_radius(shell::DOCK_RADIUS);
        shell::set_dock_width(self.bar.get_dock_width());
        shell::set_blur(glass < 1.0);
        if self.bar_mode.replace((dock, auto_hide)) != (dock, auto_hide) {
            shell::set_layout(dock, auto_hide);
            self.reveal.set(1.0);
            self.reveal_to.set(1.0);
            self.schedule_hide();
        }
    }

    /// The pointer came onto (true) or left (false) the bar.
    fn bar_hover(&self, on: bool) {
        if on {
            self.hide_wait.stop();
            self.slide_to(1.0);
        } else {
            self.schedule_hide();
        }
    }

    /// With auto-hide, slides the bar away shortly after the pointer leaves
    /// it, unless a popup is open or the pointer came back.
    fn schedule_hide(&self) {
        if !shell::auto_hide() {
            return;
        }
        self.hide_wait
            .start(TimerMode::SingleShot, Duration::from_millis(600), || {
                with_app(|a| {
                    if shell::auto_hide() && !shell::bar_hovered() && a.visible.borrow().is_empty()
                    {
                        a.slide_to(0.0);
                    }
                })
            });
    }

    /// Shows the bar at once (a popup is about to open above it).
    fn reveal_now(&self) {
        if !shell::auto_hide() {
            return;
        }
        self.hide_wait.stop();
        self.slide.stop();
        self.reveal.set(1.0);
        self.reveal_to.set(1.0);
        shell::set_reveal(1.0);
    }

    /// Slides the bar toward shown (1.0) or away (0.0).
    fn slide_to(&self, target: f32) {
        if !shell::auto_hide() && target < 1.0 {
            return;
        }
        self.reveal_to.set(target);
        if (self.reveal.get() - target).abs() < 0.001 {
            return;
        }
        self.slide
            .start(TimerMode::Repeated, Duration::from_millis(15), || {
                with_app(|a| {
                    let (now, to) = (a.reveal.get(), a.reveal_to.get());
                    let step = 0.12;
                    let next = if to > now {
                        (now + step).min(to)
                    } else {
                        (now - step).max(to)
                    };
                    a.reveal.set(next);
                    // Ease out: fast at first, settling at the end.
                    let eased = 1.0 - (1.0 - next) * (1.0 - next);
                    shell::set_reveal(if to > now {
                        eased.max(next)
                    } else {
                        next * next
                    });
                    if (next - to).abs() < 0.001 {
                        shell::set_reveal(to);
                        a.slide.stop();
                    }
                })
            });
    }

    fn hwnd_of(&self, p: Popup) -> isize {
        match p {
            Popup::Launcher => self.launcher_hwnd.get(),
            Popup::AllApps => self.all_hwnd.get(),
            Popup::Menu => self.menu_hwnd.get(),
            Popup::Volume => self.volume_hwnd.get(),
            Popup::Tray => self.tray_hwnd.get(),
            Popup::Media => self.media_hwnd.get(),
            Popup::Windows => self.winlist_hwnd.get(),
        }
    }

    /// A mouse button went down somewhere while a popup was open. Outside all
    /// of them closes them, whether or not they had focus.
    fn on_click_anywhere(&self, x: i32, y: i32) {
        let open = self.visible.borrow().clone();
        if open.is_empty() {
            return;
        }
        if open.iter().any(|p| popup::contains(self.hwnd_of(*p), x, y)) {
            return;
        }
        // The menu of a tray app opened from our list: keep the list open.
        let tray_pid = self.tray_menu_pid.get();
        if tray_pid != 0 {
            let (pid, menu_like) = popup::under(x, y);
            if menu_like && popup::in_family(pid, tray_pid) {
                return;
            }
        }
        *self.click_away.borrow_mut() = Some((std::time::Instant::now(), open));
        self.hide_popups();
    }

    /// One of our popups lost focus. Clicking anywhere outside our popups
    /// closes them all; clicking from a menu back into its launcher closes
    /// just the menu.
    fn on_deactivate(&self, lost: isize, gained: isize) {
        // Appearance and the icon picker are normal windows: they stay open
        // until you close them.
        if lost == self.appearance_hwnd.get() || lost == self.picker_hwnd.get() {
            return;
        }
        // The tray list closes on a click outside it (or its app's menu),
        // never on focus alone: focus bounces when it first opens, and an
        // app's menu takes focus while the list should stay.
        if lost == self.tray_hwnd.get() {
            return;
        }
        let ours = [
            self.launcher_hwnd.get(),
            self.all_hwnd.get(),
            self.menu_hwnd.get(),
            self.volume_hwnd.get(),
            self.tray_hwnd.get(),
            self.media_hwnd.get(),
            self.winlist_hwnd.get(),
        ];
        // Focus bounced away the instant the popup appeared (common when a
        // maximized window was active): take it back instead of closing.
        if ours.contains(&lost) && !ours.contains(&gained) && popup::just_opened(lost) {
            Timer::single_shot(Duration::from_millis(30), move || popup::refocus(lost));
            return;
        }
        if lost == self.menu_hwnd.get() && self.is_visible(Popup::Menu) {
            self.menu_action.borrow_mut().take();
            let _ = self.menu.hide();
            self.set_visible(Popup::Menu, false);
        }
        if gained == 0 || !ours.contains(&gained) {
            // Give a just-opened popup a moment: focus can bounce while it appears.
            Timer::single_shot(Duration::from_millis(80), move || {
                with_app(|a| {
                    let fg = apps::foreground_raw();
                    let ours = [
                        a.launcher_hwnd.get(),
                        a.all_hwnd.get(),
                        a.menu_hwnd.get(),
                        a.volume_hwnd.get(),
                        a.tray_hwnd.get(),
                        a.media_hwnd.get(),
                        a.winlist_hwnd.get(),
                    ];
                    let tray_pid = a.tray_menu_pid.get();
                    if tray_pid != 0 && popup::in_family(popup::foreground_pid(), tray_pid) {
                        return;
                    }
                    if !ours.contains(&fg) {
                        let open = a.visible.borrow().clone();
                        if !open.is_empty() {
                            *a.click_away.borrow_mut() = Some((std::time::Instant::now(), open));
                        }
                        a.hide_popups();
                    }
                })
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Appearance, volume and wallpaper colors
// ---------------------------------------------------------------------------

impl App {
    /// Changes the config, saves it and restyles everything.
    /// Switches to a theme. The first time you leave a look of your own,
    /// it's kept as "My look" so you can come back to it.
    fn apply_theme(&self, i: usize) {
        let list = theme_list();
        let Some((name, look)) = list.get(i).cloned() else {
            return;
        };
        // Leaving My look for a theme: keep it first. A theme you've edited is
        // never saved over My look by switching; that takes "Keep as My look".
        let (own, current) = {
            let c = &self.state.borrow().cfg;
            (c.theme.is_empty(), crate::themes::Look::from(c))
        };
        if own && name != "My look" {
            crate::themes::save_my_look(&current);
        }
        {
            let mut st = self.state.borrow_mut();
            look.apply(&mut st.cfg);
            st.cfg.theme = if name == "My look" {
                String::new()
            } else {
                name.clone()
            };
            st.cfg.theme_edited = false;
            st.cfg.save();
            st.icons.clear();
            st.signature.clear();
        }
        self.toned.borrow_mut().clear();
        self.app_colors.borrow_mut().clear();
        self.last_tone.set(None);
        shell::set_bar_height(bar_height(&self.state.borrow().cfg));
        self.apply_style();
        self.tick_clock();
        self.refresh();
        self.fill_appearance();
        self.match_renderer();
    }

    /// Blur needs the GPU renderer, and everything else runs lighter on the
    /// software one. The renderer is picked at startup, so when the two
    /// disagree Resobar starts again with the right one.
    fn match_renderer(&self) {
        let want_gpu = {
            let c = &self.state.borrow().cfg;
            c.renderer == "gpu" || c.blur != "off"
        };
        if want_gpu != GPU.load(Ordering::SeqCst) {
            RESTART.store(true, Ordering::SeqCst);
            let _ = slint::quit_event_loop();
        }
    }

    /// Makes the current look (a theme, maybe edited) your own: My look.
    fn keep_as_mine(&self) {
        {
            let mut st = self.state.borrow_mut();
            crate::themes::save_my_look(&crate::themes::Look::from(&st.cfg));
            st.cfg.theme.clear();
            st.cfg.theme_edited = false;
            st.cfg.save();
        }
        self.fill_appearance();
    }

    fn change(&self, f: impl FnOnce(&mut Config)) {
        {
            let mut st = self.state.borrow_mut();
            let before = crate::themes::Look::from(&st.cfg);
            f(&mut st.cfg);
            // Changing a theme by hand: it's still that theme, edited. Only
            // "Keep as My look" turns it into your own look.
            if crate::themes::Look::from(&st.cfg) != before {
                mark_edited(&mut st.cfg);
            }
            st.cfg.save();
        }
        self.apply_style();
        self.fill_appearance();
    }

    fn open_appearance(self: &Rc<Self>) {
        if self.appearance_hwnd.get() == 0 {
            return;
        }
        self.hide_popups();
        self.fill_appearance();
        let s = popup::scale(self.own.get());
        let work = popup::work_area();
        let (w, h) = ((560.0 * s) as i32, (680.0 * s) as i32);
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;
        popup::place(self.appearance_hwnd.get(), x, y, w, h);
        let _ = self.appearance.show();
        popup::place(self.appearance_hwnd.get(), x, y, w, h);
        popup::focus(self.appearance_hwnd.get());
    }

    fn fill_appearance(&self) {
        let (_, accent) = self.colors();
        let st = self.state.borrow();
        let cfg = &st.cfg;
        let ui = &self.appearance;
        ui.set_tab(self.appearance_tab.get());
        let cards: Vec<ThemeCard> = theme_list()
            .iter()
            .map(|(name, look)| {
                let bar =
                    config::color(&look.bar_color, slint::Color::from_rgb_u8(0x0E, 0x12, 0x1E));
                let light = crate::themes::is_light(bar);
                let on = if cfg.theme.is_empty() {
                    name == "My look"
                } else {
                    *name == cfg.theme
                };
                ThemeCard {
                    name: if on && cfg.theme_edited {
                        format!("{name} (edited)").into()
                    } else {
                        name.clone().into()
                    },
                    bar,
                    accent: config::color(
                        &look.accent,
                        slint::Color::from_rgb_u8(0xF5, 0xA5, 0x24),
                    ),
                    ink: if light {
                        slint::Color::from_rgb_u8(0x26, 0x27, 0x2C)
                    } else {
                        slint::Color::from_rgb_u8(0xE8, 0xEC, 0xF5)
                    },
                    dock: look.bar_style == "dock",
                    bare: look.shape == "none",
                    filled: look.tile_color == "app",
                    glass: look.blur != "off",
                    selected: on,
                }
            })
            .collect();
        ui.set_themes(ModelRc::new(VecModel::from(cards)));
        ui.set_on_theme(!cfg.theme.is_empty());
        ui.set_edge_index(match cfg.edge.as_str() {
            "glow" => 1,
            "none" => 2,
            _ => 0,
        });
        ui.set_bar_style_index(if cfg.bar_style == "dock" { 1 } else { 0 });
        ui.set_blur_index(match cfg.blur.as_str() {
            "light" => 1,
            "strong" => 2,
            _ => 0,
        });
        ui.set_auto_hide(cfg.auto_hide);
        ui.set_magnify(cfg.magnify);
        ui.set_icon_size(cfg.icon_size);
        ui.set_start_options(ModelRc::new(VecModel::from(style::all_glyphs(accent))));
        ui.set_start_index(style::start_index(&cfg.start_icon) as i32);
        ui.set_shapes(ModelRc::new(VecModel::from(
            style::SHAPES
                .iter()
                .map(|s| slint::SharedString::from(*s))
                .collect::<Vec<_>>(),
        )));
        ui.set_shape_index(
            style::SHAPES
                .iter()
                .position(|s| *s == cfg.shape)
                .unwrap_or(0) as i32,
        );
        ui.set_style_index(
            style::STYLES
                .iter()
                .position(|s| *s == cfg.icon_style)
                .unwrap_or(0) as i32,
        );
        ui.set_start_pos(start_pos_index(&cfg.start_position));
        ui.set_align_index(i32::from(cfg.icon_align == "left"));
        ui.set_launcher_pos(i32::from(cfg.launcher_position == "center"));
        ui.set_line_color_index(match cfg.line_color.as_str() {
            "white" => 0,
            "accent" => 1,
            "app" => 3,
            _ => 2,
        });
        ui.set_media_player(cfg.media_player);
        ui.set_window_previews(cfg.window_previews);
        ui.set_hover_index(
            style::HOVER_EFFECTS
                .iter()
                .position(|h| *h == cfg.hover_effect)
                .unwrap_or(0) as i32,
        );
        ui.set_match_wallpaper(cfg.match_wallpaper);
        let swatches = |palette: &[(&str, &str)], current: &str| -> Vec<Swatch> {
            palette
                .iter()
                .map(|(h, n)| Swatch {
                    color: config::color(h, slint::Color::from_rgb_u8(0, 0, 0)),
                    name: (*n).into(),
                    selected: !cfg.match_wallpaper && h.eq_ignore_ascii_case(current),
                })
                .collect()
        };
        ui.set_bar_swatches(ModelRc::new(VecModel::from(swatches(
            &style::BAR_TONES,
            &cfg.bar_color,
        ))));
        ui.set_accent_swatches(ModelRc::new(VecModel::from(swatches(
            &style::ACCENTS,
            &cfg.accent,
        ))));
        ui.set_attention_swatches(ModelRc::new(VecModel::from(swatches(
            &style::ACCENTS,
            &cfg.attention,
        ))));
        ui.set_attention_name(style::color_name(&style::ACCENTS, &cfg.attention).into());
        if cfg.match_wallpaper {
            ui.set_bar_name("From wallpaper".into());
            ui.set_accent_name("From wallpaper".into());
        } else {
            ui.set_bar_name(style::color_name(&style::BAR_TONES, &cfg.bar_color).into());
            ui.set_accent_name(style::color_name(&style::ACCENTS, &cfg.accent).into());
        }
    }

    fn wire_appearance(self: &Rc<Self>) {
        let ui = &self.appearance;
        ui.on_pick_tab(|t| {
            with_app(|a| {
                a.appearance_tab.set(t);
                a.fill_appearance();
            })
        });
        ui.on_set_icon_size(|v| {
            with_app(|a| {
                if (a.state.borrow().cfg.icon_size - v).abs() < 0.5 {
                    return;
                }
                // While sliding, only resize the bar. Saving and refitting
                // maximized windows wait until the button is let go: those
                // notify every open window and are too slow to do per step.
                {
                    let mut st = a.state.borrow_mut();
                    st.cfg.icon_size = v.clamp(32.0, 72.0);
                    mark_edited(&mut st.cfg);
                }
                a.apply_style();
                a.appearance.set_icon_size(a.state.borrow().cfg.icon_size);
                shell::resize_bar(bar_height(&a.state.borrow().cfg));
            })
        });
        ui.on_icon_size_done(|wheel| {
            with_app(|a| {
                let commit = || {
                    with_app(|a| {
                        a.state.borrow().cfg.save();
                        shell::set_bar_height(bar_height(&a.state.borrow().cfg));
                    })
                };
                if wheel {
                    // The wheel has no "let go": wait for it to stop turning.
                    a.size_settle
                        .start(TimerMode::SingleShot, Duration::from_millis(400), commit);
                } else {
                    a.size_settle.stop();
                    commit();
                }
            })
        });
        ui.on_pick_start(|i| {
            with_app(|a| {
                let id = style::start_ids()
                    .get(i as usize)
                    .copied()
                    .unwrap_or("spark");
                a.change(|c| c.start_icon = id.into());
            })
        });
        ui.on_pick_shape(|i| {
            with_app(|a| {
                let id = style::SHAPES.get(i as usize).copied().unwrap_or("rounded");
                a.change(|c| c.shape = id.into());
            })
        });
        ui.on_pick_style(|i| {
            with_app(|a| {
                let id = style::STYLES.get(i as usize).copied().unwrap_or("color");
                a.change(|c| {
                    // Switching to Line starts with each app's own color.
                    if id == "line" && c.icon_style != "line" {
                        c.line_color = "app".into();
                    }
                    c.icon_style = id.into();
                });
            })
        });
        ui.on_pick_start_pos(|i| {
            with_app(|a| {
                let id = START_POSITIONS
                    .get(i as usize)
                    .copied()
                    .unwrap_or("far-left");
                a.change(|c| c.start_position = id.into());
            })
        });
        ui.on_pick_align(|i| {
            with_app(|a| a.change(|c| c.icon_align = if i == 1 { "left" } else { "center" }.into()))
        });
        ui.on_pick_launcher_pos(|i| {
            with_app(|a| {
                a.change(|c| {
                    c.launcher_position = if i == 1 { "center" } else { "above-start" }.into()
                })
            })
        });
        ui.on_pick_hover(|i| {
            with_app(|a| {
                let id = style::HOVER_EFFECTS
                    .get(i as usize)
                    .copied()
                    .unwrap_or("lift");
                a.change(|c| c.hover_effect = id.into());
            })
        });
        ui.on_pick_theme(|i| with_app(|a| a.apply_theme(i as usize)));
        ui.on_keep_as_mine(|| with_app(|a| a.keep_as_mine()));
        ui.on_pick_edge(|i| {
            with_app(|a| {
                a.change(|c| {
                    c.edge = match i {
                        1 => "glow",
                        2 => "none",
                        _ => "default",
                    }
                    .into()
                })
            })
        });
        ui.on_pick_bar_style(|i| {
            with_app(|a| a.change(|c| c.bar_style = if i == 1 { "dock" } else { "bar" }.into()))
        });
        ui.on_pick_blur(|i| {
            with_app(|a| {
                let level = match i {
                    1 => "light",
                    2 => "strong",
                    _ => "off",
                };
                a.change(|c| c.blur = level.into());
                // Blur needs the GPU renderer, which is picked at startup:
                // start again with it.
                a.match_renderer();
            })
        });
        ui.on_toggle_auto_hide(|| with_app(|a| a.change(|c| c.auto_hide = !c.auto_hide)));
        ui.on_toggle_magnify(|| with_app(|a| a.change(|c| c.magnify = !c.magnify)));
        ui.on_toggle_previews(|| {
            with_app(|a| a.change(|c| c.window_previews = !c.window_previews))
        });
        ui.on_toggle_media(|| {
            with_app(|a| {
                a.change(|c| c.media_player = !c.media_player);
                if a.state.borrow().cfg.media_player {
                    a.start_media();
                    a.show_media();
                } else {
                    a.bar.set_media_visible(false);
                }
            })
        });
        ui.on_toggle_match(|| {
            with_app(|a| {
                a.change(|c| c.match_wallpaper = !c.match_wallpaper);
                if a.state.borrow().cfg.match_wallpaper {
                    // Work the colors out again right away.
                    *a.wall_stamp.borrow_mut() = None;
                    a.check_wallpaper();
                }
            })
        });
        ui.on_pick_bar(|i| {
            with_app(|a| {
                if let Some((h, _)) = style::BAR_TONES.get(i as usize) {
                    a.change(|c| {
                        c.bar_color = (*h).into();
                        c.match_wallpaper = false;
                    });
                }
            })
        });
        ui.on_pick_attention(|i| {
            with_app(|a| {
                if let Some((h, _)) = style::ACCENTS.get(i as usize) {
                    a.change(|c| c.attention = (*h).into());
                }
            })
        });
        ui.on_custom_attention(|| {
            with_app(|a| {
                let current = config::color(
                    &a.state.borrow().cfg.attention,
                    slint::Color::from_rgb_u8(0xFF, 0x8A, 0x4C),
                );
                let picked = colorpick::pick(
                    a.appearance_hwnd.get(),
                    (current.red(), current.green(), current.blue()),
                );
                if let Some((r, g, b)) = picked {
                    a.change(|c| c.attention = style::hex(slint::Color::from_rgb_u8(r, g, b)));
                }
            })
        });
        ui.on_pick_accent(|i| {
            with_app(|a| {
                if let Some((h, _)) = style::ACCENTS.get(i as usize) {
                    a.change(|c| {
                        c.accent = (*h).into();
                        c.match_wallpaper = false;
                    });
                }
            })
        });
        ui.on_custom_bar(|| {
            with_app(|a| {
                let (current, _) = a.colors();
                let picked = colorpick::pick(
                    a.appearance_hwnd.get(),
                    (current.red(), current.green(), current.blue()),
                );
                if let Some((r, g, b)) = picked {
                    a.change(|c| {
                        c.bar_color = style::hex(slint::Color::from_rgb_u8(r, g, b));
                        c.match_wallpaper = false;
                    });
                }
            })
        });
        ui.on_custom_accent(|| {
            with_app(|a| {
                let (_, current) = a.colors();
                let picked = colorpick::pick(
                    a.appearance_hwnd.get(),
                    (current.red(), current.green(), current.blue()),
                );
                if let Some((r, g, b)) = picked {
                    a.change(|c| {
                        c.accent = style::hex(slint::Color::from_rgb_u8(r, g, b));
                        c.match_wallpaper = false;
                    });
                }
            })
        });
        ui.on_pick_line_color(|i| {
            with_app(|a| {
                a.change(|c| {
                    c.line_color = match i {
                        1 => "accent",
                        3 => "app",
                        _ => "white",
                    }
                    .into()
                })
            })
        });
        ui.on_custom_line_color(|| {
            with_app(|a| {
                let (_, accent) = a.colors();
                let current = line_color(&a.state.borrow().cfg, accent);
                let picked = colorpick::pick(
                    a.appearance_hwnd.get(),
                    (current.red(), current.green(), current.blue()),
                );
                if let Some((r, g, b)) = picked {
                    a.change(|c| c.line_color = style::hex(slint::Color::from_rgb_u8(r, g, b)));
                }
            })
        });
        ui.on_open_config(open_config_file);
        ui.on_exit_app(|| {
            let _ = slint::quit_event_loop();
        });
        ui.on_close_window(|| {
            with_app(|a| {
                a.hide_tip();
                let _ = a.appearance.hide();
            })
        });
    }

    // -----------------------------------------------------------------------
    // Volume
    // -----------------------------------------------------------------------

    fn poll_volume(&self) {
        if let Some((v, m)) = audio::get() {
            self.bar.set_volume(v);
            self.bar.set_muted(m);
            self.volume.set_volume(v);
            self.volume.set_muted(m);
        }
    }

    fn wire_volume(self: &Rc<Self>) {
        self.bar.on_volume_clicked(|| {
            with_app(|a| {
                if a.just_clicked_away(Popup::Volume) {
                    a.click_away.borrow_mut().take();
                } else if a.is_visible(Popup::Volume) {
                    a.hide_popups();
                } else {
                    a.open_volume();
                }
            })
        });
        self.bar.on_volume_scrolled(|dy| {
            with_app(|a| {
                let current = a.bar.get_volume();
                let step = if dy > 0.0 { 0.02 } else { -0.02 };
                audio::set_volume((current + step).clamp(0.0, 1.0));
                a.poll_volume();
            })
        });
        self.bar.on_net_clicked(|| {
            with_app(|a| {
                a.hide_popups();
                apps::launch("ms-settings:network-status", None);
            })
        });
        self.volume.on_set_volume(|v| {
            with_app(|a| {
                audio::set_volume(v);
                a.poll_volume();
            })
        });
        self.volume.on_toggle_mute(|| {
            with_app(|a| {
                audio::set_mute(!a.volume.get_muted());
                a.poll_volume();
            })
        });
        self.volume.on_open_settings(|| {
            with_app(|a| {
                a.hide_popups();
                apps::launch("ms-settings:sound", None);
            })
        });
        self.volume.on_dismiss(|| with_app(|a| a.hide_popups()));
        self.volume.on_pick_device(|i| {
            with_app(|a| {
                let id = a.audio_ids.borrow().get(i as usize).cloned();
                if let Some(id) = id {
                    audio::set_default(&id);
                    // Windows also reports the change; this just shows it at once.
                    a.audio_lists_changed();
                }
            })
        });
        self.volume.on_set_app_volume(|i, v| {
            with_app(|a| {
                let key = a.audio_keys.borrow().get(i as usize).cloned();
                if let Some(key) = key {
                    audio::set_session_volume(&key, v);
                    use slint::Model;
                    let apps = a.volume.get_apps();
                    if let Some(mut row) = apps.row_data(i as usize) {
                        row.volume = v;
                        if v > 0.0 {
                            row.muted = false;
                        }
                        apps.set_row_data(i as usize, row);
                    }
                }
            })
        });
        self.volume.on_toggle_app_mute(|i| {
            with_app(|a| {
                let key = a.audio_keys.borrow().get(i as usize).cloned();
                if let Some(key) = key {
                    use slint::Model;
                    let apps = a.volume.get_apps();
                    if let Some(mut row) = apps.row_data(i as usize) {
                        row.muted = !row.muted;
                        audio::set_session_mute(&key, row.muted);
                        apps.set_row_data(i as usize, row);
                    }
                }
            })
        });
    }

    /// Output devices or apps playing sound changed (or the default moved).
    fn audio_lists_changed(&self) {
        if self.is_visible(Popup::Volume) {
            self.fill_audio();
            self.place_volume(false);
        } else {
            self.bar
                .set_audio_kind(kind_name(audio::default_kind()).into());
        }
    }

    /// Fills the panel's device list and app mixer.
    fn fill_audio(&self) {
        let devices = audio::devices();
        let kind = devices
            .iter()
            .find(|d| d.default)
            .map(|d| d.kind)
            .unwrap_or(audio::Kind::Speakers);
        self.bar.set_audio_kind(kind_name(kind).into());
        self.volume.set_kind(kind_name(kind).into());
        *self.audio_ids.borrow_mut() = devices.iter().map(|d| d.id.clone()).collect();
        let rows: Vec<AudioDevice> = devices
            .iter()
            .map(|d| AudioDevice {
                name: d.name.clone().into(),
                detail: d.detail.clone().into(),
                kind: kind_name(d.kind).into(),
                on: d.default,
            })
            .collect();
        self.volume.set_devices(ModelRc::new(VecModel::from(rows)));

        let sessions = audio::sessions(std::process::id());
        *self.audio_keys.borrow_mut() = sessions.iter().map(|s| s.key.clone()).collect();
        let apps: Vec<AudioApp> = sessions.iter().map(|s| self.audio_app(s)).collect();
        self.volume.set_apps(ModelRc::new(VecModel::from(apps)));
    }

    /// One mixer row: the app's name and icon as Resobar knows them.
    fn audio_app(&self, s: &audio::Session) -> AudioApp {
        if s.system {
            return AudioApp {
                name: "System sounds".into(),
                line: "M10 5a2 2 0 1 1 4 0a7 7 0 0 1 4 6v3a4 4 0 0 0 2 3h-16a4 4 0 0 0 2 -3v-3a7 7 0 0 1 4 -6M9 17v1a3 3 0 0 0 6 0v-1".into(),
                letter: "S".into(),
                volume: s.volume,
                muted: s.muted,
                ..Default::default()
            };
        }
        let exe = s.key.as_str();
        let store_id = apps::app_of_pid(s.pid)
            .and_then(|(_, aumid)| aumid)
            .map(|id| format!(r"shell:AppsFolder\{id}"));
        // The name the launcher uses, then the bar's pins, then the program's own.
        let known = {
            let catalog = self.catalog.borrow();
            catalog
                .iter()
                .find(|c| {
                    c.exe
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(exe))
                        || store_id
                            .as_deref()
                            .is_some_and(|id| c.launch.eq_ignore_ascii_case(id))
                })
                .map(|c| (c.name.clone(), c.image.clone()))
        };
        let pinned = self
            .state
            .borrow()
            .cfg
            .pinned
            .iter()
            .find(|p| p.path.eq_ignore_ascii_case(exe))
            .cloned();
        let name = known
            .as_ref()
            .map(|(n, _)| n.clone())
            .or_else(|| pinned.as_ref().map(|p| p.name.clone()))
            .or_else(|| (!s.label.is_empty()).then(|| s.label.clone()))
            .or_else(|| apps::file_description(exe))
            .unwrap_or_else(|| {
                Path::new(exe)
                    .file_stem()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let image = match known.and_then(|(_, img)| img) {
            Some(img) => Some(img),
            None => {
                let mut st = self.state.borrow_mut();
                icon_for(&mut st.icons, exe, pinned.as_ref())
            }
        };
        let line = line_icon(&self.state.borrow().cfg, &name, exe);
        AudioApp {
            letter: name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_default()
                .into(),
            name: name.into(),
            has_icon: image.is_some(),
            icon: image.unwrap_or_default(),
            line: line.into(),
            volume: s.volume,
            muted: s.muted,
        }
    }

    fn open_volume(self: &Rc<Self>) {
        self.reveal_now();
        if self.volume_hwnd.get() == 0 {
            return;
        }
        self.hide_popups();
        self.poll_volume();
        self.fill_audio();
        self.place_volume(true);
        let _ = self.volume.show();
        self.place_volume(false);
        popup::focus(self.volume_hwnd.get());
        self.set_visible(Popup::Volume, true);
    }

    /// Sizes the volume panel to its lists and sets it above the bar. On
    /// first opening it goes under the pointer; later it keeps its spot.
    fn place_volume(&self, at_pointer: bool) {
        let s = popup::scale(self.own.get());
        let bar = popup::window_rect(self.own.get());
        let w = (380.0 * s) as i32;
        let h = (self.volume.get_needed_height() * s).ceil() as i32;
        let gap = (10.0 * s) as i32;
        let x = if at_pointer {
            let (cx, _) = popup::cursor();
            (cx - w / 2).min(bar.right - w - gap).max(bar.left + 10)
        } else {
            popup::window_rect(self.volume_hwnd.get()).left
        };
        let y = bar.top - h - gap;
        popup::place(self.volume_hwnd.get(), x, y, w, h);
    }

    // -----------------------------------------------------------------------
    // Wallpaper colors
    // -----------------------------------------------------------------------

    /// If matching is on and the wallpaper changed, works out new colors in
    /// the background.
    fn check_wallpaper(&self) {
        if !self.state.borrow().cfg.match_wallpaper {
            return;
        }
        let stamp = wallpaper::stamp();
        if stamp.is_none() {
            return;
        }
        if *self.wall_stamp.borrow() == stamp {
            return;
        }
        *self.wall_stamp.borrow_mut() = stamp;
        std::thread::spawn(|| {
            let colors = wallpaper::thumbnail().map(|px| style::colors_from_pixels(&px));
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|a| {
                    if let Some(c) = colors {
                        a.wall_colors.set(Some(c));
                    }
                    a.apply_style();
                    a.fill_appearance();
                })
            });
        });
    }
}

// ---------------------------------------------------------------------------
// System tray
// ---------------------------------------------------------------------------

fn on_tray_change() {
    with_app(|a| a.update_tray());
}

impl App {
    fn wire_tray(self: &Rc<Self>) {
        self.bar.on_eject_clicked(|| {
            with_app(|a| a.hide_popups());
            if let Some(idx) = tray::eject_index() {
                tray::click(idx, tray::Click::Left);
            }
        });
        self.bar.on_tray_clicked(|| {
            with_app(|a| {
                if a.just_clicked_away(Popup::Tray) {
                    a.click_away.borrow_mut().take();
                } else if a.is_visible(Popup::Tray) {
                    a.hide_popups();
                } else {
                    a.open_tray();
                }
            })
        });
        let click = |i: i32, kind: fn() -> tray::Click| {
            with_app(|a| {
                let idx = a.shown_tray.borrow().get(i as usize).copied();
                // Opening an app: close our list so its window comes to the front.
                a.hide_popups();
                if let Some(idx) = idx {
                    tray::click(idx, kind());
                }
            })
        };
        let menu = |i: i32| {
            with_app(|a| {
                // The app's menu: keep our list open behind it.
                if let Some(idx) = a.shown_tray.borrow().get(i as usize).copied() {
                    a.tray_menu_pid.set(tray::owner_pid(idx).unwrap_or(0));
                    tray::click(idx, tray::Click::Right);
                }
            })
        };
        self.tray_popup
            .on_left(move |i| click(i, || tray::Click::Left));
        self.tray_popup
            .on_double(move |i| click(i, || tray::Click::Double));
        self.tray_popup.on_right(menu);
        self.tray_popup.on_dismiss(|| with_app(|a| a.hide_popups()));
    }

    /// Icons changed: update the button's count and the open list.
    fn update_tray(&self) {
        let count = tray::visible().len();
        self.bar.set_tray_count(count as i32);
        self.bar.set_eject_visible(tray::eject_index().is_some());
        if self.is_visible(Popup::Tray) {
            if count == 0 {
                self.hide_popups();
            } else {
                self.fill_tray();
            }
        }
    }

    /// Fills the list; returns how many rows it has.
    fn fill_tray(&self) -> usize {
        let icons = tray::visible();
        let entries: Vec<TrayEntry> = icons
            .iter()
            .map(|(_, tip, image, exe)| {
                let mut lines = tip.lines().map(str::trim).filter(|l| !l.is_empty());
                let name = lines
                    .next()
                    .map(str::to_string)
                    .unwrap_or_else(|| self.name_for(exe));
                let detail = lines.next().unwrap_or("").to_string();
                TrayEntry {
                    letter: letter(&name),
                    name: name.into(),
                    detail: detail.into(),
                    has_icon: image.is_some(),
                    icon: image.clone().unwrap_or_default(),
                }
            })
            .collect();
        *self.shown_tray.borrow_mut() = icons.iter().map(|(i, ..)| *i).collect();
        let n = entries.len();
        self.tray_popup
            .set_items(ModelRc::new(VecModel::from(entries)));
        n
    }

    fn open_tray(self: &Rc<Self>) {
        self.reveal_now();
        if self.tray_hwnd.get() == 0 {
            return;
        }
        self.hide_popups();
        let n = self.fill_tray();
        if n == 0 {
            return;
        }
        let s = popup::scale(self.own.get());
        let bar = popup::window_rect(self.own.get());
        let rows = n.min(9) as f32;
        let (w, h) = (
            (320.0 * s) as i32,
            ((20.0 + 30.0 + rows * 46.0 + 4.0) * s) as i32,
        );
        let (cx, _) = popup::cursor();
        let x = (cx - w / 2)
            .min(bar.right - w - (10.0 * s) as i32)
            .max(bar.left + 10);
        let y = bar.top - h - (10.0 * s) as i32;
        popup::place(self.tray_hwnd.get(), x, y, w, h);
        let _ = self.tray_popup.show();
        popup::place(self.tray_hwnd.get(), x, y, w, h);
        popup::focus(self.tray_hwnd.get());
        self.set_visible(Popup::Tray, true);
        self.bar.set_tray_open(true);
    }
}

// ---------------------------------------------------------------------------
// Matching windows to pinned apps
// ---------------------------------------------------------------------------

/// The ways a pinned app can be recognized.
struct PinId {
    /// Exact .exe path and/or "shell:appsfolder\<id>" (lower-case).
    keys: Vec<String>,
    /// Store package family, e.g. "microsoft.gamingapp_8wekyb3d8bbwe".
    family: Option<String>,
    /// Install folder of the pinned .exe.
    dir: Option<String>,
    /// The pin's own app ID (lower-case), when it has one.
    app_id: Option<String>,
}

impl PinId {
    fn of(p: &Pinned) -> PinId {
        let path = p.path.to_lowercase();
        let launch = p.launch.as_deref().map(str::to_lowercase);
        let mut keys = vec![path.clone()];
        if let Some(l) = launch
            .as_ref()
            .filter(|l| l.starts_with("shell:appsfolder"))
        {
            keys.push(l.clone());
        }
        let family = launch
            .as_deref()
            .and_then(package_family)
            .or_else(|| package_family(&path));
        PinId {
            keys,
            family,
            dir: install_dir(&path),
            app_id: p.app_id.as_deref().map(str::to_lowercase),
        }
    }
}

/// Which pinned app a window belongs to. Tries, in order:
///
/// 1. the same app ID (how web apps / PWAs are told apart from their browser);
/// 2. the exact program or Start-menu entry;
/// 3. the same Store package;
/// 4. the same install folder (launchers like Ubisoft Connect or Amazon Games
///    start one program that opens a window from another).
///
/// A pin with its own app ID never claims, by program or folder, a window that
/// reports a different app ID: that's what keeps a PWA's pin from lighting up
/// for the browser, and the browser's pin from lighting up for the PWA.
fn match_pin(
    pins: &[PinId],
    exe: &str,
    app_key: Option<&str>,
    aumid: Option<&str>,
) -> Option<usize> {
    let window_id = aumid.map(str::to_lowercase);
    if let Some(id) = &window_id {
        if let Some(i) = pins
            .iter()
            .position(|p| p.app_id.as_deref() == Some(id.as_str()))
        {
            return Some(i);
        }
    }
    let compatible = |p: &PinId| match (&p.app_id, &window_id) {
        (Some(pin_id), Some(win_id)) => pin_id == win_id,
        _ => true,
    };
    if let Some(i) = pins.iter().position(|p| {
        compatible(p)
            && p.keys
                .iter()
                .any(|k| k == exe || Some(k.as_str()) == app_key)
    }) {
        return Some(i);
    }
    let family = window_id
        .as_deref()
        .and_then(package_family)
        .or_else(|| package_family(exe));
    if let Some(f) = family {
        if let Some(i) = pins
            .iter()
            .position(|p| p.family.as_deref() == Some(f.as_str()))
        {
            return Some(i);
        }
    }
    let dir = install_dir(exe)?;
    pins.iter().position(|p| {
        compatible(p)
            && match &p.dir {
                Some(pd) => {
                    let inside = dir == *pd
                        || (dir.starts_with(&format!("{pd}\\"))
                            && dir[pd.len()..].matches('\\').count() <= 3);
                    // Games installed under a store's own folder are separate apps.
                    inside && !dir.contains("\\steamapps\\")
                }
                None => false,
            }
    })
}

/// "Microsoft.GamingApp_8wekyb3d8bbwe!App" from "shell:AppsFolder\Microsoft.GamingApp_8wekyb3d8bbwe!App".
fn app_id_of_launch(launch: &str) -> Option<String> {
    let lower = launch.to_lowercase();
    lower
        .starts_with("shell:appsfolder\\")
        .then(|| launch["shell:appsfolder\\".len()..].to_string())
        .filter(|s| !s.is_empty())
}

/// "microsoft.gamingapp_8wekyb3d8bbwe" from an app ID
/// ("...appsfolder\Microsoft.GamingApp_8wekyb3d8bbwe!App") or from a path inside
/// "C:\Program Files\WindowsApps\Microsoft.GamingApp_<version>_x64__8wekyb3d8bbwe\...".
fn package_family(s: &str) -> Option<String> {
    let s = s.to_lowercase();
    if let Some(bang) = s.find('!') {
        let before = &s[..bang];
        let fam = before.rsplit('\\').next().unwrap_or(before);
        return fam.contains('_').then(|| fam.to_string());
    }
    let i = s.find("\\windowsapps\\")?;
    let folder = s[i + "\\windowsapps\\".len()..].split('\\').next()?;
    let name = folder.split('_').next()?;
    let publisher = folder.rsplit("__").next()?;
    (folder.contains("__") && !name.is_empty()).then(|| format!("{name}_{publisher}"))
}

/// The folder an .exe lives in, unless it's part of Windows itself (where
/// unrelated programs sit side by side).
fn install_dir(exe: &str) -> Option<String> {
    let exe = exe.to_lowercase();
    if !exe.ends_with(".exe") || exe.starts_with("c:\\windows\\") || exe.contains("\\windowsapps\\")
    {
        return None;
    }
    // Split on '\\' directly so this behaves the same everywhere.
    exe.rsplit_once('\\').map(|(dir, _)| dir.to_string())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Finds the installed-app entry for a pinned app: same app ID first, then
/// same name, then the same .exe, but only if no other app uses that .exe.
fn catalog_index_for(
    catalog: &[CatalogApp],
    name: &str,
    launch: Option<&str>,
    path: &str,
) -> Option<usize> {
    let path = path.to_lowercase();
    for key in [launch.unwrap_or(""), path.as_str()] {
        if !key.is_empty() {
            if let Some(i) = catalog
                .iter()
                .position(|c| c.launch.eq_ignore_ascii_case(key))
            {
                return Some(i);
            }
        }
    }
    if let Some(i) = catalog
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case(name.trim()))
    {
        return Some(i);
    }
    let mut by_exe = catalog
        .iter()
        .enumerate()
        .filter(|(_, c)| c.exe.as_deref() == Some(path.as_str()));
    match (by_exe.next(), by_exe.next()) {
        (Some((i, _)), None) => Some(i),
        _ => None,
    }
}

fn item(id: i32, label: &str) -> MenuItem {
    MenuItem {
        id,
        label: label.into(),
        kind: "item".into(),
    }
}
fn danger(id: i32, label: &str) -> MenuItem {
    MenuItem {
        id,
        label: label.into(),
        kind: "danger".into(),
    }
}
fn header(label: &str) -> MenuItem {
    MenuItem {
        id: 0,
        label: label.into(),
        kind: "header".into(),
    }
}
fn separator() -> MenuItem {
    MenuItem {
        id: 0,
        label: "".into(),
        kind: "separator".into(),
    }
}

fn open_config_file() {
    let path = format!("\"{}\"", config::path().display());
    apps::launch("notepad.exe", Some(&path));
}

/// Bar height in logical pixels: tile + room for the indicator.
fn bar_height(cfg: &Config) -> f32 {
    cfg.icon_size + 14.0 + 16.0
}

fn lighten(c: slint::Color, t: f32) -> slint::Color {
    let f = |v: u8| (v as f32 + (255.0 - v as f32) * t).round() as u8;
    slint::Color::from_rgb_u8(f(c.red()), f(c.green()), f(c.blue()))
}

/// True if a taskbar pin and an app-list entry are the same program.
fn pin_is_app(p: &Pinned, c: &CatalogApp) -> bool {
    let same = |a: &str, b: &str| !a.is_empty() && a.eq_ignore_ascii_case(b);
    let path_matches =
        c.exe.as_deref().is_some_and(|e| same(&p.path, e)) || same(&p.path, &c.launch);
    let launch_matches = p.launch.as_deref().is_some_and(|l| same(l, &c.launch));
    // A shared helper (browser web apps) only counts with a matching name.
    let shared = p.path.to_lowercase().ends_with("_proxy.exe");
    launch_matches || (path_matches && (!shared || plain_name(&p.name) == plain_name(&c.name)))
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
            // Prefer the shortcut / app-list entry's icon if there is one.
            let source = pinned
                .and_then(|p| p.launch.clone())
                .unwrap_or_else(|| key.to_string());
            icons::icon_for_file(&source).map(|px| pixels_to_image(&px))
        })
        .clone()
}

fn launch_entry(entry: &Entry, pinned: Option<&Pinned>) {
    match pinned {
        Some(p) => apps::launch(p.launch.as_deref().unwrap_or(&p.path), p.args.as_deref()),
        None => apps::launch(&entry.key, None),
    }
}

const START_POSITIONS: [&str; 3] = ["far-left", "left-of-icons", "right-of-icons"];

fn start_pos_index(id: &str) -> i32 {
    START_POSITIONS.iter().position(|p| *p == id).unwrap_or(0) as i32
}

// ---------------------------------------------------------------------------
// Media: what's playing
// ---------------------------------------------------------------------------

impl App {
    /// Starts watching Windows' media controls (once).
    fn start_media(&self) {
        if self.media_tx.borrow().is_some() {
            return;
        }
        let tx = media::start(|snap| with_app(|a| a.on_media(snap)));
        *self.media_tx.borrow_mut() = Some(tx);
    }

    fn media_cmd(&self, cmd: media::Cmd) {
        if let Some(tx) = self.media_tx.borrow().as_ref() {
            let _ = tx.send(cmd);
        }
    }

    fn on_media(&self, snap: Option<media::Snapshot>) {
        *self.media_now.borrow_mut() = snap.map(|s| (s, std::time::Instant::now()));
        self.show_media();
    }

    /// Puts the current state on the pill and, if it's open, the panel.
    fn show_media(&self) {
        let on = self.state.borrow().cfg.media_player;
        let now = self.media_now.borrow();
        let Some((snap, _)) = now.as_ref().filter(|_| on) else {
            drop(now);
            self.bar.set_media_visible(false);
            if self.is_visible(Popup::Media) {
                self.hide_popups();
            }
            return;
        };
        let art = snap.art.as_ref().map(|a| {
            Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &a.rgba, a.width, a.height,
            ))
        });
        let b = &self.bar;
        b.set_media_visible(true);
        b.set_media_title(snap.title.clone().into());
        b.set_media_artist(snap.artist.clone().into());
        b.set_media_has_art(art.is_some());
        b.set_media_art(art.clone().unwrap_or_default());
        b.set_media_playing(snap.playing);

        let m = &self.media;
        m.set_source(self.media_source_name(&snap.source).into());
        m.set_track_title(snap.title.clone().into());
        m.set_artist(snap.artist.clone().into());
        m.set_album(snap.album.clone().into());
        m.set_has_art(art.is_some());
        m.set_art(art.unwrap_or_default());
        m.set_playing(snap.playing);
        m.set_can_play_pause(snap.can_play_pause);
        m.set_can_prev(snap.can_prev);
        m.set_can_next(snap.can_next);
        m.set_can_shuffle(snap.can_shuffle);
        m.set_can_repeat(snap.can_repeat);
        m.set_can_seek(snap.can_seek);
        m.set_shuffle(snap.shuffle);
        m.set_repeat(snap.repeat as i32);
        m.set_has_timeline(snap.duration > 0.0);
        drop(now);
        self.tick_media();
    }

    /// Moves the progress bar along to now.
    fn tick_media(&self) {
        let now = self.media_now.borrow();
        let Some((snap, at)) = now.as_ref() else {
            return;
        };
        let mut pos = snap.position;
        if snap.playing {
            pos += at.elapsed().as_secs_f64();
        }
        let pos = pos.min(snap.duration);
        let m = &self.media;
        m.set_progress(if snap.duration > 0.0 {
            (pos / snap.duration) as f32
        } else {
            0.0
        });
        m.set_position_text(clock_text(pos).into());
        m.set_duration_text(clock_text(snap.duration).into());
    }

    /// A readable name for the app that's playing.
    fn media_source_name(&self, source: &str) -> String {
        let id = source.to_lowercase();
        let catalog = self.catalog.borrow();
        if id.contains('!') {
            let key = format!(r"shell:appsfolder\{id}");
            if let Some(c) = catalog.iter().find(|c| c.launch.eq_ignore_ascii_case(&key)) {
                return c.name.clone();
            }
        }
        let exe = if id.ends_with(".exe") {
            id.clone()
        } else {
            format!("{id}.exe")
        };
        let mut by_exe = catalog.iter().filter(|c| {
            c.exe
                .as_deref()
                .is_some_and(|e| e.ends_with(&format!(r"\{exe}")))
        });
        if let (Some(c), None) = (by_exe.next(), by_exe.next()) {
            return c.name.clone();
        }
        // "Spotify.exe" -> "Spotify"; "Microsoft.ZuneMusic_8wekyb3d8bbwe!App" -> "Microsoft.ZuneMusic".
        let name = source.split('!').next().unwrap_or(source);
        let name = name.split('_').next().unwrap_or(name);
        name.trim_end_matches(".exe")
            .trim_end_matches(".EXE")
            .to_string()
    }

    /// Brings the playing app to the front (or starts it).
    fn open_media_source(&self) {
        let Some(source) = self
            .media_now
            .borrow()
            .as_ref()
            .map(|(s, _)| s.source.to_lowercase())
        else {
            return;
        };
        let exe = if source.ends_with(".exe") {
            source.clone()
        } else {
            format!("{source}.exe")
        };
        let hit = apps::list_windows(self.own.get()).into_iter().find(|w| {
            w.aumid
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&source))
                || w.exe.ends_with(&format!(r"\{exe}"))
        });
        self.hide_popups();
        match hit {
            Some(w) => apps::activate(w.hwnd),
            None if source.contains('!') => {
                apps::launch(&format!(r"shell:AppsFolder\{source}"), None)
            }
            None => {}
        }
    }

    fn open_media(&self) {
        self.reveal_now();
        if self.media_hwnd.get() == 0 || self.media_now.borrow().is_none() {
            return;
        }
        self.hide_popups();
        self.show_media();
        let s = popup::scale(self.own.get());
        let bar = popup::window_rect(self.own.get());
        let mon = popup::monitor_area();
        let (w, h) = ((380.0 * s) as i32, (304.0 * s) as i32);
        // Centered over the pill, kept on screen.
        let pill_mid =
            bar.left + ((self.bar.get_media_x() + self.bar.get_media_w() / 2.0) * s) as i32;
        let x = (pill_mid - w / 2)
            .min(mon.right - w - (10.0 * s) as i32)
            .max(mon.left + (10.0 * s) as i32);
        let y = bar.top - h - (10.0 * s) as i32;
        popup::place(self.media_hwnd.get(), x, y, w, h);
        let _ = self.media.show();
        popup::place(self.media_hwnd.get(), x, y, w, h);
        popup::focus(self.media_hwnd.get());
        self.set_visible(Popup::Media, true);
        self.bar.set_media_open(true);
        // The progress bar only needs moving while the panel is open.
        self.media_tick
            .start(TimerMode::Repeated, Duration::from_millis(500), || {
                with_app(|a| a.tick_media())
            });
    }

    fn wire_media(self: &Rc<Self>) {
        self.bar.on_media_clicked(|| {
            with_app(|a| {
                if a.just_clicked_away(Popup::Media) {
                    a.click_away.borrow_mut().take();
                } else if a.is_visible(Popup::Media) {
                    a.hide_popups();
                } else {
                    a.open_media();
                }
            })
        });
        let m = &self.media;
        m.on_play_pause(|| with_app(|a| a.media_cmd(media::Cmd::PlayPause)));
        m.on_next(|| with_app(|a| a.media_cmd(media::Cmd::Next)));
        m.on_prev(|| with_app(|a| a.media_cmd(media::Cmd::Prev)));
        m.on_toggle_shuffle(|| {
            with_app(|a| {
                let on = a.media.get_shuffle();
                a.media.set_shuffle(!on);
                a.media_cmd(media::Cmd::Shuffle(!on));
            })
        });
        m.on_cycle_repeat(|| {
            with_app(|a| {
                // Off -> whole list -> one track -> off.
                let next = match a.media.get_repeat() {
                    0 => 2,
                    2 => 1,
                    _ => 0,
                };
                a.media.set_repeat(next);
                a.media_cmd(media::Cmd::Repeat(next as u8));
            })
        });
        m.on_seek(|f| {
            with_app(|a| {
                let target = a.media_now.borrow_mut().as_mut().map(|(s, at)| {
                    // Show the jump right away.
                    s.position = s.duration * f as f64;
                    *at = std::time::Instant::now();
                    s.position
                });
                if let Some(secs) = target {
                    a.tick_media();
                    a.media_cmd(media::Cmd::Seek(secs));
                }
            })
        });
        m.on_open_player(|| with_app(|a| a.open_media_source()));
        m.on_dismiss(|| with_app(|a| a.hide_popups()));
    }
}

/// 83.4 -> "1:23"; 3725 -> "1:02:05".
fn clock_text(secs: f64) -> String {
    let t = secs.max(0.0) as u64;
    let (h, m, s) = (t / 3600, (t / 60) % 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

// ---------------------------------------------------------------------------
// Line icons
// ---------------------------------------------------------------------------

/// An app's name with case, spaces and punctuation ignored, so the bar's
/// "EpicGamesLauncher" and All apps' "Epic Games Launcher" are one app.
fn plain_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The settings key for an app's program, when that program is its own: an
/// .exe, or a Store app's id. Browser web apps share one helper program, so
/// they go by name instead.
fn program_key(exe: &str) -> Option<String> {
    let e = exe.trim().to_lowercase();
    let own = !e.is_empty() && !e.ends_with("_proxy.exe") && !e.ends_with(".lnk");
    own.then(|| format!("app:{e}"))
}

/// Finds a per-app setting (line icon, line color) whichever window it was
/// set from: by program first, then by name.
fn app_setting<'a>(map: &'a BTreeMap<String, String>, name: &str, exe: &str) -> Option<&'a String> {
    if let Some(v) = program_key(exe).and_then(|k| map.get(&k)) {
        return Some(v);
    }
    let plain = plain_name(name);
    map.iter()
        .find(|(k, _)| !k.starts_with("app:") && plain_name(k) == plain)
        .map(|(_, v)| v)
}

/// Sets (or with None, clears) a per-app setting, replacing any copies saved
/// under its other names.
fn set_app_setting(
    map: &mut BTreeMap<String, String>,
    name: &str,
    exe: &str,
    value: Option<String>,
) {
    let program = program_key(exe);
    let plain = plain_name(name);
    map.retain(|k, _| {
        Some(k) != program.as_ref() && (k.starts_with("app:") || plain_name(k) != plain)
    });
    if let Some(v) = value {
        map.insert(program.unwrap_or(plain), v);
    }
}

/// The line icon to draw for an app (path data), or "" for its own icon.
fn line_icon(cfg: &Config, name: &str, exe: &str) -> &'static str {
    if cfg.icon_style != "line" {
        return "";
    }
    let chosen = app_setting(&cfg.line_icons, name, exe).map(String::as_str);
    let icon = match chosen {
        Some("none") => None,
        Some(icon) => Some(icon),
        None => crate::lineicons::auto_match(name, exe),
    };
    icon.and_then(crate::lineicons::path).unwrap_or("")
}

/// The online icon picked for an app, drawn as published, if Line style is on.
fn online_icon(cfg: &Config, name: &str, exe: &str, color: slint::Color) -> Option<Image> {
    if cfg.icon_style != "line" {
        return None;
    }
    let id = app_setting(&cfg.line_icons, name, exe)?;
    crate::iconify::image(id, color)
}

/// The theme gallery: your own look first (once saved), then the built-ins.
/// The look was changed by hand. On a theme, that makes it an edited theme;
/// on My look, it simply stays yours.
fn mark_edited(cfg: &mut Config) {
    if !cfg.theme.is_empty() {
        cfg.theme_edited = true;
    }
}

fn theme_list() -> Vec<(String, crate::themes::Look)> {
    let mut v = Vec::new();
    if let Some(mine) = crate::themes::my_look() {
        v.push(("My look".to_string(), mine));
    }
    for t in crate::themes::builtins() {
        v.push((t.name.to_string(), t.look));
    }
    v
}

/// A color from a setting, or None when the setting is empty.
fn opt_color(hex: &str) -> Option<slint::Color> {
    if hex.trim().is_empty() {
        return None;
    }
    let c = config::color(hex, slint::Color::from_argb_u8(0, 0, 0, 0));
    (c.alpha() > 0).then_some(c)
}

fn cfg_blur(c: &Config) -> &str {
    c.blur.as_str()
}

fn kind_name(k: audio::Kind) -> &'static str {
    match k {
        audio::Kind::Speakers => "speakers",
        audio::Kind::Headphones => "headphones",
        audio::Kind::Display => "display",
    }
}

fn line_color(cfg: &Config, accent: slint::Color) -> slint::Color {
    match cfg.line_color.as_str() {
        // "app": each icon gets its own color; this is for icons without one.
        "white" | "app" => slint::Color::from_rgb_u8(0xE8, 0xEC, 0xF5),
        "accent" => accent,
        hex => config::color(hex, slint::Color::from_rgb_u8(0xE8, 0xEC, 0xF5)),
    }
}

impl App {
    /// Opens the icon picker for one app.
    fn open_icon_picker(&self, name: &str, exe: &str) {
        if self.picker_hwnd.get() == 0 {
            return;
        }
        self.hide_popups();
        *self.picker_for.borrow_mut() = Some((name.to_string(), exe.to_string()));
        let current = app_setting(&self.state.borrow().cfg.line_icons, name, exe)
            .cloned()
            .unwrap_or_default();
        let p = &self.picker;
        p.set_app_name(name.into());
        p.set_current(current.into());
        p.set_query("".into());
        // Opens on the built-in icons, or online if that's where the current pick came from.
        let online = crate::iconify::is_online(&p.get_current());
        self.picker_online.set(online);
        p.set_online(online);
        self.fill_picker("");
        let s = popup::scale(self.own.get());
        let work = popup::work_area();
        let (w, h) = ((560.0 * s) as i32, (600.0 * s) as i32);
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;
        popup::place(self.picker_hwnd.get(), x, y, w, h);
        let _ = p.show();
        popup::place(self.picker_hwnd.get(), x, y, w, h);
        popup::focus(self.picker_hwnd.get());
        p.invoke_focus_search();
    }

    fn fill_picker(&self, query: &str) {
        if self.picker_online.get() {
            self.search_online(query);
            return;
        }
        self.online_wait.stop();
        self.picker.set_status("".into());
        // With no search, start with the brand logos: they're what apps want most.
        let icons: Vec<PickIcon> = if query.trim().is_empty() {
            crate::lineicons::brands()
        } else {
            crate::lineicons::search(query, 400)
        }
        .into_iter()
        .map(|i| PickIcon {
            name: i.name.into(),
            path: i.path.into(),
            ..Default::default()
        })
        .collect();
        self.picker.set_icons(ModelRc::new(VecModel::from(icons)));
    }

    /// Searches Iconify once typing pauses. The current pick (if online) shows
    /// while the box is empty.
    fn search_online(&self, query: &str) {
        let gen = self.online_gen.get() + 1;
        self.online_gen.set(gen);
        self.online_wait.stop();
        let query = query.trim().to_string();
        if query.is_empty() {
            self.picker.set_status("".into());
            let current = self.picker.get_current().to_string();
            let color = self.picker.get_line_color();
            let icons: Vec<PickIcon> = crate::iconify::image(&current, color)
                .map(|svg| PickIcon {
                    name: current.clone().into(),
                    label: current.trim_start_matches("iconify:").into(),
                    has_svg: true,
                    svg,
                    ..Default::default()
                })
                .into_iter()
                .collect();
            self.picker.set_icons(ModelRc::new(VecModel::from(icons)));
            return;
        }
        self.online_wait.start(
            TimerMode::SingleShot,
            Duration::from_millis(450),
            move || {
                with_app(|a| {
                    if a.online_gen.get() != gen {
                        return;
                    }
                    a.picker.set_status("Searching…".into());
                    let q = query.clone();
                    std::thread::spawn(move || {
                        let found = crate::iconify::search(&q);
                        let _ = slint::invoke_from_event_loop(move || {
                            with_app(|a| a.show_online(gen, found));
                        });
                    });
                })
            },
        );
    }

    fn show_online(&self, gen: u64, found: Option<Vec<crate::iconify::Found>>) {
        if gen != self.online_gen.get() || !self.picker_online.get() {
            return;
        }
        let Some(found) = found else {
            self.picker.set_status("Couldn't reach Iconify".into());
            return;
        };
        let color = self.picker.get_line_color();
        let mut svgs = self.online_found.borrow_mut();
        svgs.clear();
        let icons: Vec<PickIcon> = found
            .into_iter()
            .filter_map(|f| {
                let svg = crate::iconify::preview(&f.svg, color)?;
                let short = f.id.trim_start_matches("iconify:").to_string();
                let label = [short.as_str(), f.set.as_str(), f.license.as_str()]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" · ");
                svgs.insert(f.id.clone(), f.svg);
                Some(PickIcon {
                    name: f.id.into(),
                    label: label.into(),
                    has_svg: true,
                    svg,
                    ..Default::default()
                })
            })
            .collect();
        self.picker.set_status(
            if icons.is_empty() {
                "No icons found"
            } else {
                ""
            }
            .into(),
        );
        self.picker.set_icons(ModelRc::new(VecModel::from(icons)));
    }

    /// Drops the picker's online results (and any search still running).
    fn forget_online(&self) {
        self.online_wait.stop();
        self.online_gen.set(self.online_gen.get() + 1);
        self.online_found.borrow_mut().clear();
    }

    /// Picking an online icon keeps its SVG on disk first.
    fn pick_icon(&self, id: &str) {
        if crate::iconify::is_online(id) {
            let svg = self.online_found.borrow().get(id).cloned();
            match svg {
                Some(svg) => {
                    if !crate::iconify::save(id, &svg) {
                        return;
                    }
                }
                // Already saved (the current pick, shown with an empty search).
                None if crate::iconify::image(id, self.picker.get_line_color()).is_some() => {}
                None => return,
            }
        }
        self.set_line_icon(id);
    }

    /// Saves the choice for the app being picked for ("" = automatic).
    fn set_line_icon(&self, choice: &str) {
        let Some((name, exe)) = self.picker_for.borrow().clone() else {
            return;
        };
        {
            let mut st = self.state.borrow_mut();
            let value = (!choice.is_empty()).then(|| choice.to_string());
            set_app_setting(&mut st.cfg.line_icons, &name, &exe, value);
            // Picking an icon means wanting to see it.
            if choice != "none" && !choice.is_empty() && st.cfg.icon_style != "line" {
                st.cfg.icon_style = "line".into();
                mark_edited(&mut st.cfg);
            }
            st.cfg.save();
            st.signature.clear();
        }
        let _ = self.picker.hide();
        self.forget_online();
        self.apply_style();
        self.refresh();
        self.fill_appearance();
        if self.is_visible(Popup::Launcher) {
            self.fill_launcher();
        }
        if self.is_visible(Popup::AllApps) {
            let f = self.all.get_filter();
            self.fill_all_apps(&f);
        }
    }

    fn wire_picker(self: &Rc<Self>) {
        let p = &self.picker;
        p.on_query_edited(|q| with_app(|a| a.fill_picker(&q)));
        p.on_pick(|name| with_app(|a| a.pick_icon(&name)));
        p.on_toggle_online(|| {
            with_app(|a| {
                let online = !a.picker_online.get();
                a.picker_online.set(online);
                a.picker.set_online(online);
                a.online_gen.set(a.online_gen.get() + 1);
                let q = a.picker.get_query().to_string();
                a.fill_picker(&q);
            })
        });
        p.on_use_auto(|| with_app(|a| a.set_line_icon("")));
        p.on_use_own(|| with_app(|a| a.set_line_icon("none")));
        p.on_close_window(|| {
            with_app(|a| {
                let _ = a.picker.hide();
                a.forget_online();
            })
        });
    }
}

// ---------------------------------------------------------------------------
// Window list and attention
// ---------------------------------------------------------------------------

impl App {
    /// Shows previews of app `i`'s windows above its icon (anchored at
    /// `anchor_x`, in bar coordinates). Hover-opened previews don't take focus.
    fn open_previews(&self, i: usize, by_hover: bool, anchor_x: f32) {
        self.reveal_now();
        let Some(entry) = self.state.borrow().entries.get(i).cloned() else {
            return;
        };
        if entry.windows.is_empty() || self.winlist_hwnd.get() == 0 {
            return;
        }
        self.hide_popups();
        *self.winlist_for.borrow_mut() = (entry.key.clone(), entry.windows.clone());
        self.preview_anchor.set(anchor_x);
        let icon = {
            let mut st = self.state.borrow_mut();
            let pinned = entry.pinned.and_then(|p| st.cfg.pinned.get(p).cloned());
            icon_for(&mut st.icons, &entry.key, pinned.as_ref())
        };
        self.winlist.set_app_name(entry.name.clone().into());
        self.winlist.set_app_has_icon(icon.is_some());
        self.winlist.set_app_icon(icon.unwrap_or_default());
        self.layout_previews();
        if !by_hover {
            popup::focus(self.winlist_hwnd.get());
        }
        self.set_visible(Popup::Windows, true);
    }

    /// Fills, sizes and places the previews and their live thumbnails.
    fn layout_previews(&self) {
        let windows = self.winlist_for.borrow().1.clone();
        let focus = apps::foreground_raw();
        let entries: Vec<WinEntry> = windows
            .iter()
            .map(|&h| {
                let title = apps::window_title(h);
                WinEntry {
                    title: if title.is_empty() {
                        "(untitled)".into()
                    } else {
                        title.into()
                    },
                    focused: h == focus,
                    minimized: apps::is_minimized(h),
                }
            })
            .collect();
        self.winlist
            .set_windows(ModelRc::new(VecModel::from(entries)));

        let s = popup::scale(self.own.get());
        let bar = popup::window_rect(self.own.get());
        let mon = popup::monitor_area();
        let w = (self.winlist.get_wanted_width() * s).round() as i32;
        let h = (self.winlist.get_wanted_height() * s).round() as i32;
        let mid = bar.left + (self.preview_anchor.get() * s) as i32;
        let x = (mid - w / 2)
            .min(mon.right - w - (10.0 * s) as i32)
            .max(mon.left + (10.0 * s) as i32);
        let y = bar.top - h - (10.0 * s) as i32;
        let hwnd = self.winlist_hwnd.get();
        popup::place(hwnd, x, y, w, h);
        let _ = self.winlist.show();
        popup::place(hwnd, x, y, w, h);

        // Live pictures, each inside its card's box (windowlist.slint:
        // box 220 x 138 at card + 8, 52; inset 3 so the outlines show).
        let mut thumbs = self.thumbs.borrow_mut();
        thumbs.clear();
        for (n, &src) in windows.iter().enumerate() {
            let t = thumbs::Thumb::new(hwnd, src);
            if let Some(t) = &t {
                let px = |v: f32| (v * s).round() as i32;
                let left = 10.0 + n as f32 * 246.0 + 8.0 + 3.0;
                t.place(windows::Win32::Foundation::RECT {
                    left: px(left),
                    top: px(52.0 + 3.0),
                    right: px(left + 214.0),
                    bottom: px(52.0 + 3.0 + 132.0),
                });
            }
            thumbs.push(t);
        }
    }

    /// The pointer went onto or off app `i`'s icon.
    fn on_app_hover(&self, i: i32, on: bool) {
        if on {
            shell::mark_hover(self.tip_state());
        }
        // Tooltip with the app's name, unless previews will show instead.
        if on {
            let (name, has_windows) = match self.state.borrow().entries.get(i as usize) {
                Some(e) => (e.name.clone(), !e.windows.is_empty()),
                None => (String::new(), false),
            };
            let previews = self.state.borrow().cfg.window_previews && has_windows;
            if previews {
                self.hide_tip();
            } else {
                self.tip_hover(self.own.get(), &name, self.bar.get_hover_x(), 6.0, true);
            }
        } else {
            self.hide_tip();
        }
        if !on {
            if self.hover_tile.get() == i {
                self.hover_tile.set(-1);
            }
            self.hover_timer.stop();
            if self.is_visible(Popup::Windows) {
                self.watch_leave();
            }
            return;
        }
        self.hover_tile.set(i);
        if !self.state.borrow().cfg.window_previews {
            return;
        }
        // Another popup is open: stay out of its way.
        if self.visible.borrow().iter().any(|p| *p != Popup::Windows) {
            return;
        }
        let (key, has_windows) = match self.state.borrow().entries.get(i as usize) {
            Some(e) => (e.key.clone(), !e.windows.is_empty()),
            None => return,
        };
        let showing = self.is_visible(Popup::Windows);
        if !has_windows {
            // Nothing to preview; let the other app's previews go.
            if showing {
                self.hide_popups();
            }
            return;
        }
        if showing {
            // Already showing previews: switch at once.
            if self.winlist_for.borrow().0 != key {
                self.open_previews(i as usize, true, self.bar.get_hover_x());
            }
            return;
        }
        self.hover_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(450),
            move || {
                with_app(|a| {
                    let busy = a.visible.borrow().iter().any(|p| *p != Popup::Windows);
                    if a.hover_tile.get() == i && !busy {
                        a.open_previews(i as usize, true, a.bar.get_hover_x());
                    }
                })
            },
        );
    }

    /// Closes the previews once the pointer is off both them and the icons.
    fn watch_leave(&self) {
        self.leave_timer
            .start(TimerMode::Repeated, Duration::from_millis(300), || {
                with_app(|a| {
                    if !a.is_visible(Popup::Windows) {
                        a.leave_timer.stop();
                        return;
                    }
                    let (x, y) = popup::cursor();
                    if a.hover_tile.get() >= 0 || popup::contains(a.winlist_hwnd.get(), x, y) {
                        return;
                    }
                    a.leave_timer.stop();
                    a.hide_popups();
                })
            });
    }

    fn wire_window_list(self: &Rc<Self>) {
        self.bar
            .on_app_hover(|i, on| with_app(|a| a.on_app_hover(i, on)));
        self.bar.on_tip(|t, x, y, on| {
            with_app(|a| a.tip_hover(a.own.get(), &t, x, y, on));
        });
        self.winlist.on_activate(|i| {
            with_app(|a| {
                let h = a.winlist_for.borrow().1.get(i as usize).copied();
                a.hide_popups();
                if let Some(h) = h {
                    apps::activate(h);
                }
            })
        });
        self.winlist.on_close_one(|i| {
            with_app(|a| {
                let Some(h) = a.winlist_for.borrow().1.get(i as usize).copied() else {
                    return;
                };
                apps::close(h);
                // Give the window a moment to close (or ask to save first).
                Timer::single_shot(Duration::from_millis(350), || {
                    with_app(|a| {
                        if !a.is_visible(Popup::Windows) {
                            return;
                        }
                        let left: Vec<isize> = a
                            .winlist_for
                            .borrow()
                            .1
                            .iter()
                            .copied()
                            .filter(|&w| apps::is_window(w))
                            .collect();
                        if left.is_empty() {
                            a.hide_popups();
                            return;
                        }
                        a.winlist_for.borrow_mut().1 = left;
                        a.layout_previews();
                        a.refresh();
                    })
                });
            })
        });
        self.winlist.on_dismiss(|| with_app(|a| a.hide_popups()));
        self.winlist.on_tip(|t, x, y, on| {
            with_app(|a| a.tip_hover(a.winlist_hwnd.get(), &t, x, y, on));
        });
        self.media.on_tip(|t, x, y, on| {
            with_app(|a| a.tip_hover(a.media_hwnd.get(), &t, x, y, on));
        });
        self.appearance.on_tip(|t, x, y, on| {
            with_app(|a| a.tip_hover(a.appearance_hwnd.get(), &t, x, y, on));
        });
        self.volume.on_tip(|t, x, y, on| {
            with_app(|a| a.tip_hover(a.volume_hwnd.get(), &t, x, y, on));
        });
    }

    /// Shell events: an app asking for attention, or windows activating or
    /// closing (which ends the request).
    fn on_shell_event(&self, code: u32, h: isize) {
        let changed = match code {
            shell::SHELL_FLASH => {
                // Already in front: nothing to point at.
                h != apps::foreground_raw() && self.attention.borrow_mut().insert(h)
            }
            shell::SHELL_ACTIVATED | shell::SHELL_RUDE_ACTIVATED | shell::SHELL_DESTROYED => {
                self.attention.borrow_mut().remove(&h)
            }
            _ => false,
        };
        if changed {
            self.state.borrow_mut().signature.clear();
            self.refresh_soon();
        }
    }
}

impl App {
    /// A line icon's own color: one picked for the app, or (with "App
    /// colors") the main color of its real icon. None = the shared line color.
    fn line_tint(
        &self,
        cfg: &Config,
        name: &str,
        exe: &str,
        icon: Option<&Image>,
    ) -> Option<slint::Color> {
        if cfg.icon_style != "line" {
            return None;
        }
        let key = name.to_lowercase();
        if let Some(hex) = app_setting(&cfg.line_tints, name, exe) {
            return Some(config::color(
                hex,
                slint::Color::from_rgb_u8(0xE8, 0xEC, 0xF5),
            ));
        }
        if cfg.line_color != "app" {
            return None;
        }
        if let Some(c) = self.app_colors.borrow().get(&key) {
            return *c;
        }
        let c = icon
            .and_then(|i| i.to_rgba8())
            .and_then(|px| style::icon_color(px.as_bytes()));
        // Only remember real answers: an icon may still be loading.
        if icon.is_some() {
            self.app_colors.borrow_mut().insert(key, c);
        }
        c
    }

    /// Opens the color dialog for one app's line icon.
    fn pick_line_tint(&self, name: &str, exe: &str, icon: Option<Image>) {
        let current = {
            let (_, accent) = self.colors();
            let st = self.state.borrow();
            self.line_tint(&st.cfg, name, exe, icon.as_ref())
                .unwrap_or_else(|| line_color(&st.cfg, accent))
        };
        let picked = colorpick::pick(
            self.own.get(),
            (current.red(), current.green(), current.blue()),
        );
        if let Some((r, g, b)) = picked {
            self.set_line_tint(
                name,
                exe,
                Some(style::hex(slint::Color::from_rgb_u8(r, g, b))),
            );
        }
    }

    fn set_line_tint(&self, name: &str, exe: &str, hex: Option<String>) {
        {
            let mut st = self.state.borrow_mut();
            set_app_setting(&mut st.cfg.line_tints, name, exe, hex);
            st.cfg.save();
            st.signature.clear();
        }
        self.refresh();
        if self.is_visible(Popup::Launcher) {
            self.fill_launcher();
        }
        if self.is_visible(Popup::AllApps) {
            let f = self.all.get_filter();
            self.fill_all_apps(&f);
        }
    }

    fn has_line_tint(&self, name: &str, exe: &str) -> bool {
        app_setting(&self.state.borrow().cfg.line_tints, name, exe).is_some()
    }
}

// ---------------------------------------------------------------------------
// Tooltips
// ---------------------------------------------------------------------------

impl App {
    /// The pointer went onto (`on`) or off an item in window `owner`; `x` is
    /// its middle and `y` its top, in that window's coordinates.
    fn tip_hover(&self, owner: isize, text: &str, x: f32, y: f32, on: bool) {
        if !on || text.is_empty() {
            self.hide_tip();
            return;
        }
        let text = text.to_string();
        // Gliding from one item to the next: show at once.
        let quick = self.tip_showing.get()
            || self
                .tip_hidden_at
                .get()
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        let show = move || with_app(|a| a.show_tip(owner, &text, x, y));
        if quick {
            self.tip_timer.stop();
            show();
        } else {
            self.tip_timer
                .start(TimerMode::SingleShot, Duration::from_millis(550), show);
        }
    }

    fn show_tip(&self, owner: isize, text: &str, x: f32, y: f32) {
        let h = self.tip_hwnd.get();
        if h == 0 || owner == 0 {
            return;
        }
        self.tip.set_text(text.into());
        let s = popup::scale(owner);
        let win = popup::window_rect(owner);
        let mon = popup::monitor_area();
        let w = (self.tip.get_wanted_width() * s).round() as i32;
        let th = (self.tip.get_wanted_height() * s).round() as i32;
        let gap = (6.0 * s) as i32;
        let cx = win.left + (x * s) as i32;
        let left = (cx - w / 2).min(mon.right - w - gap).max(mon.left + gap);
        let mut above = win.top + (y * s) as i32 - th - gap;
        // Tooltips for things on the bar sit fully above the bar.
        if owner == self.own.get() {
            above = above.min(win.top - th - gap);
        }
        // No room above: show it under the item instead.
        let top = if above < mon.top {
            win.top + (y * s) as i32 + (40.0 * s) as i32 + gap
        } else {
            above
        };
        popup::place(h, left, top, w, th);
        self.tip_showing.set(true);
    }

    /// Whether a tooltip is up (or gliding), for the frame diagnostics.
    fn tip_state(&self) -> &'static str {
        let gliding = self
            .tip_hidden_at
            .get()
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        if self.tip_showing.get() || gliding {
            "tip shown"
        } else if self.is_visible(Popup::Windows) {
            "previews"
        } else {
            "tip waiting"
        }
    }

    fn hide_tip(&self) {
        self.tip_timer.stop();
        if self.tip_showing.replace(false) {
            self.tip_hidden_at.set(Some(std::time::Instant::now()));
            popup::park(self.tip_hwnd.get());
        }
    }
}

// ---------------------------------------------------------------------------
// Resizing the launcher
// ---------------------------------------------------------------------------

/// A launcher resize in progress: edge, pointer and window at the start.
type ResizeStart = (String, (i32, i32), windows::Win32::Foundation::RECT);

/// The launcher's smallest size (logical pixels).
const LAUNCHER_MIN: (f32, f32) = (520.0, 540.0);

impl App {
    /// The launcher's size in physical pixels: the saved one, kept between
    /// the smallest size and what fits on screen.
    fn launcher_size_px(&self, s: f32) -> (i32, i32) {
        let [w, h] = self
            .state
            .borrow()
            .cfg
            .launcher_size
            .unwrap_or([LAUNCHER_MIN.0, LAUNCHER_MIN.1]);
        let work = popup::work_area();
        let max_w = (work.right - work.left) - (24.0 * s) as i32;
        let max_h = (work.bottom - work.top) - (24.0 * s) as i32;
        let w = ((w.max(LAUNCHER_MIN.0) * s) as i32).min(max_w);
        let h = ((h.max(LAUNCHER_MIN.1) * s) as i32).min(max_h);
        (w, h)
    }

    fn resize_launcher_begin(&self, edge: &str) {
        let start = popup::window_rect(self.launcher_hwnd.get());
        *self.launcher_resize.borrow_mut() = Some((edge.to_string(), popup::cursor(), start));
    }

    /// Follows the pointer while an edge or corner is dragged.
    fn resize_launcher_drag(&self) {
        let Some((edge, (cx0, cy0), r0)) = self.launcher_resize.borrow().clone() else {
            return;
        };
        let (cx, cy) = popup::cursor();
        let (dx, dy) = (cx - cx0, cy - cy0);
        let s = popup::scale(self.launcher_hwnd.get());
        let work = popup::work_area();
        let (min_w, min_h) = ((LAUNCHER_MIN.0 * s) as i32, (LAUNCHER_MIN.1 * s) as i32);
        let (mut l, mut t, mut r, mut b) = (r0.left, r0.top, r0.right, r0.bottom);
        // Move the dragged sides, keeping the size within limits and the
        // window on screen.
        if edge.contains('w') {
            l = (r0.left + dx).clamp(work.left, r - min_w);
        }
        if edge.contains('e') {
            r = (r0.right + dx).clamp(l + min_w, work.right);
        }
        if edge.contains('n') {
            t = (r0.top + dy).clamp(work.top, b - min_h);
        }
        if edge.contains('s') {
            b = (r0.bottom + dy).clamp(t + min_h, work.bottom);
        }
        popup::place(self.launcher_hwnd.get(), l, t, r - l, b - t);
    }

    /// Remembers the new size for next time.
    fn resize_launcher_end(&self) {
        if self.launcher_resize.borrow_mut().take().is_none() {
            return;
        }
        let r = popup::window_rect(self.launcher_hwnd.get());
        let s = popup::scale(self.launcher_hwnd.get());
        let size = [
            ((r.right - r.left) as f32 / s).round(),
            ((r.bottom - r.top) as f32 / s).round(),
        ];
        let mut st = self.state.borrow_mut();
        st.cfg.launcher_size = Some(size);
        st.cfg.save();
    }

    fn wire_launcher_resize(self: &Rc<Self>) {
        self.launcher
            .on_resize_begin(|e| with_app(|a| a.resize_launcher_begin(&e)));
        self.launcher
            .on_resize_drag(|| with_app(|a| a.resize_launcher_drag()));
        self.launcher
            .on_resize_end(|| with_app(|a| a.resize_launcher_end()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_settings_match_across_names() {
        let mut map = BTreeMap::new();
        // Old configs saved by name, as the bar names it.
        map.insert("epicgameslauncher".to_string(), "brand-epic".to_string());
        let exe = r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe";
        assert_eq!(
            app_setting(&map, "Epic Games Launcher", exe).map(String::as_str),
            Some("brand-epic")
        );
        // Setting it again from All apps replaces the old copy, keyed by program.
        set_app_setting(&mut map, "Epic Games Launcher", exe, Some("rocket".into()));
        assert_eq!(map.len(), 1);
        assert_eq!(
            app_setting(&map, "EpicGamesLauncher", exe).map(String::as_str),
            Some("rocket")
        );
        set_app_setting(&mut map, "EpicGamesLauncher", exe, None);
        assert!(map.is_empty());
    }

    #[test]
    fn web_apps_go_by_name() {
        let mut map = BTreeMap::new();
        let proxy = r"C:\Users\x\AppData\Local\Vivaldi\Application\vivaldi_proxy.exe";
        set_app_setting(&mut map, "Envelop", proxy, Some("seedling".into()));
        assert_eq!(
            app_setting(&map, "Envelop", proxy).map(String::as_str),
            Some("seedling")
        );
        assert_eq!(app_setting(&map, "Other Web App", proxy), None);
    }
}
