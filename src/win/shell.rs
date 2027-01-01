//! Taking over from the Windows taskbar, and giving control back.
//!
//! Take-over: switch the Windows taskbar to auto-hide (which frees its strip of
//! the screen), hide its window, then register our own window as an "app bar"
//! along the bottom edge so maximized windows stop above it.
//!
//! Restore does the reverse. It is idempotent and is also run by the watchdog
//! process if we crash, and by `resobar.exe --restore`.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::OnceLock;

use windows::core::BOOL;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    DefSubclassProc, SHAppBarMessage, SetWindowSubclass, ABE_BOTTOM, ABM_GETSTATE, ABM_NEW,
    ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE, ABN_FULLSCREENAPP, ABN_POSCHANGED,
    APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, IsZoomed, KillTimer, RegisterWindowMessageW, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE, HWND_BOTTOM, HWND_TOPMOST,
    SPI_SETWORKAREA, STYLESTRUCT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_USER, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

const ABS_AUTOHIDE: u32 = 0x1;
const APPBAR_CALLBACK: u32 = WM_USER + 0x101;

static BAR_HWND: AtomicIsize = AtomicIsize::new(0);
/// Bar height in logical pixels (scaled by the monitor's DPI when applied).
static BAR_HEIGHT_LOGICAL: AtomicU32 = AtomicU32::new(0);
static FULLSCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set while the size slider is moving; screen space is reserved once it stops.
/// Window events from the shell (an app asking for attention, a window being
/// activated or closed): (code, window).
static ON_SHELL: std::sync::OnceLock<fn(u32, isize)> = std::sync::OnceLock::new();
static SHELLHOOK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// Codes passed to the `listen_shell` callback.
pub const SHELL_FLASH: u32 = 0x8006; // HSHELL_FLASH: app wants attention
pub const SHELL_ACTIVATED: u32 = 4; // HSHELL_WINDOWACTIVATED
pub const SHELL_RUDE_ACTIVATED: u32 = 0x8004; // HSHELL_RUDEAPPACTIVATED
pub const SHELL_DESTROYED: u32 = 2; // HSHELL_WINDOWDESTROYED

/// Starts receiving shell window events on the bar window.
pub fn listen_shell(on_event: fn(u32, isize)) {
    let _ = ON_SHELL.set(on_event);
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        SHELLHOOK.get_or_init(|| RegisterWindowMessageW(w!("SHELLHOOK")));
        let _ = windows::Win32::UI::WindowsAndMessaging::RegisterShellHookWindow(hwnd);
    }
}

/// Called when the display, the work area or power state changes (resolution,
/// scaling, waking from sleep): anything that can knock the bar out of place.
static ON_DISPLAY: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

pub fn on_display_change(f: fn()) {
    let _ = ON_DISPLAY.set(f);
}

/// Called when Windows says the wallpaper changed.
static ON_WALLPAPER: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

pub fn on_wallpaper_change(f: fn()) {
    let _ = ON_WALLPAPER.set(f);
}

static RESIZING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

fn hwnd_from(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

/// Explorer's taskbar window. (Resobar's tray host uses the same window class,
/// so skip any that belong to this process.)
fn windows_taskbar() -> Option<HWND> {
    let me = std::process::id();
    let mut after: Option<HWND> = None;
    unsafe {
        loop {
            let h = FindWindowExW(None, after, w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != me {
                return Some(h);
            }
            after = Some(h);
        }
    }
}

/// Sends an app-bar message to Explorer. Windows delivers these to the first
/// "Shell_TrayWnd" window it finds, which is Resobar's own tray while it hosts
/// icons, and their data can only be read by the process it was addressed
/// to. Passed along from Resobar, Explorer couldn't read them and kept the
/// bar's first size forever (and put the usable area back to it). So for the
/// moment of the call, Explorer's taskbar goes first.
unsafe fn appbar_msg(msg: u32, data: &mut APPBARDATA) -> usize {
    let hosting = crate::win::tray::hosting();
    if hosting {
        if let Some(theirs) = windows_taskbar() {
            let _ = SetWindowPos(
                theirs,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    let r = SHAppBarMessage(msg, data);
    if hosting {
        crate::win::tray::keep_on_top();
    }
    r
}

fn abd(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    }
}

/// Hides the Windows taskbar. Returns its previous auto-hide state so it can be
/// put back exactly as the user had it.
pub fn hide_windows_taskbar() -> u32 {
    let Some(tray) = windows_taskbar() else {
        return 0;
    };
    unsafe {
        let mut data = abd(tray);
        let prev = appbar_msg(ABM_GETSTATE, &mut data) as u32;
        data.lParam = LPARAM(ABS_AUTOHIDE as isize);
        appbar_msg(ABM_SETSTATE, &mut data);
        let _ = ShowWindow(tray, SW_HIDE);
        prev
    }
}

/// Re-hides the Windows taskbar if Explorer brought it back (e.g. after Explorer
/// restarted). Cheap; called on a timer.
pub fn keep_windows_taskbar_hidden() {
    if let Some(tray) = windows_taskbar() {
        unsafe {
            if IsWindowVisible(tray).as_bool() {
                let mut data = abd(tray);
                data.lParam = LPARAM(ABS_AUTOHIDE as isize);
                appbar_msg(ABM_SETSTATE, &mut data);
                let _ = ShowWindow(tray, SW_HIDE);
            }
        }
    }
}

/// Puts the Windows taskbar back the way it was.
pub fn restore_windows_taskbar(prev_state: u32) {
    if let Some(tray) = windows_taskbar() {
        unsafe {
            let mut data = abd(tray);
            data.lParam = LPARAM(prev_state as isize);
            appbar_msg(ABM_SETSTATE, &mut data);
            let _ = ShowWindow(tray, SW_SHOW);
            // Resobar keeps it out of the always-on-top group while running
            // (so apps find Resobar's tray first); put it back.
            let _ = SetWindowPos(
                tray,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Makes our window a proper bar: no Alt+Tab entry, registered as an app bar on
/// the bottom edge of the primary monitor, and notified of full-screen apps.
pub fn become_appbar(hwnd: HWND, height_logical: f32) {
    BAR_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    BAR_HEIGHT_LOGICAL.store(height_logical.round() as u32, Ordering::SeqCst);
    TASKBAR_CREATED.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });

    unsafe {
        // Tool window: keeps the bar out of Alt+Tab and off any taskbar.
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        // No-activate: clicking the bar must not steal focus from the app you were in.
        let ex = (ex | WS_EX_TOOLWINDOW.0 as isize | WS_EX_NOACTIVATE.0 as isize)
            & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);

        let mut data = abd(hwnd);
        data.uCallbackMessage = APPBAR_CALLBACK;
        appbar_msg(ABM_NEW, &mut data);

        let _ = SetWindowSubclass(hwnd, Some(subclass_proc), 1, 0);
    }
    position_appbar();
}

/// Changes the bar height (e.g. after the icon size changed) and re-docks it.
pub fn set_bar_height(height_logical: f32) {
    RESIZING.store(false, Ordering::SeqCst);
    BAR_HEIGHT_LOGICAL.store(height_logical.round() as u32, Ordering::SeqCst);
    position_appbar();
}

/// Moves and resizes the bar only, without reserving screen space. Used while
/// the size slider is moving; `set_bar_height` follows once it stops.
pub fn resize_bar(height_logical: f32) {
    RESIZING.store(true, Ordering::SeqCst);
    BAR_HEIGHT_LOGICAL.store(height_logical.round() as u32, Ordering::SeqCst);
    place_window();
}

// ---------------------------------------------------------------------------
// Where the bar goes: full width along the bottom, or a floating dock; shown,
// or slid away (auto-hide) leaving a thin strip at the edge.
// ---------------------------------------------------------------------------

static DOCK: AtomicBool = AtomicBool::new(false);
static AUTO_HIDE: AtomicBool = AtomicBool::new(false);
/// The dock's width in logical pixels (its contents).
static DOCK_W: AtomicU32 = AtomicU32::new(600);
/// How far the bar is shown, 0 (slid away) to 1000 (fully shown).
static REVEAL: AtomicU32 = AtomicU32::new(1000);
/// The size the rounded window shape was last made for.
static SHAPED: AtomicU32 = AtomicU32::new(0);

/// Gap between a floating dock and the screen edge (logical pixels).
const DOCK_MARGIN: f32 = 12.0;
/// A floating dock's corner radius (logical pixels).
pub const DOCK_RADIUS: f32 = 20.0;
/// What stays on screen of a slid-away bar, for the pointer to find.
const EDGE_STRIP: i32 = 2;

/// Switches between the full-width bar and the floating dock, and auto-hide
/// on or off.
pub fn set_layout(dock: bool, auto_hide: bool) {
    log_layout(format!(
        "style {}{}",
        if dock {
            "floating dock"
        } else {
            "full-width bar"
        },
        if auto_hide { ", auto-hide" } else { "" }
    ));
    DOCK.store(dock, Ordering::SeqCst);
    AUTO_HIDE.store(auto_hide, Ordering::SeqCst);
    REVEAL.store(1000, Ordering::SeqCst);
    position_appbar();
}

/// The dock's contents changed width.
pub fn set_dock_width(width_logical: f32) {
    let w = width_logical.round().max(100.0) as u32;
    if DOCK_W.load(Ordering::SeqCst) == w {
        return;
    }
    if !DOCK.load(Ordering::SeqCst) {
        DOCK_W.store(w, Ordering::SeqCst);
        return;
    }
    // A width that keeps flipping (a layout feeding back into itself) must
    // not keep the bar busy resizing: hold still and note it.
    if !burst_ok(&DOCK_BURST, 10) {
        return;
    }
    DOCK_W.store(w, Ordering::SeqCst);
    place_window();
}

/// Recent times something happened, to catch runaway repeats.
static DOCK_BURST: std::sync::Mutex<Vec<std::time::Instant>> = std::sync::Mutex::new(Vec::new());
static AREA_BURST: std::sync::Mutex<Vec<std::time::Instant>> = std::sync::Mutex::new(Vec::new());

/// False once `limit` events have happened within two seconds (and logs it once).
fn burst_ok(times: &std::sync::Mutex<Vec<std::time::Instant>>, limit: usize) -> bool {
    let now = std::time::Instant::now();
    let Ok(mut t) = times.lock() else { return true };
    t.retain(|x| now.duration_since(*x) < std::time::Duration::from_secs(2));
    if t.len() >= limit {
        if t.len() == limit {
            t.push(now);
            drop(t);
            log_layout("stopped a runaway repeat (held for 2 seconds)".into());
        }
        return false;
    }
    t.push(now);
    true
}

fn work_area_change_allowed() -> bool {
    burst_ok(&AREA_BURST, 6)
}

static LAYOUT_LOG: std::sync::Mutex<std::collections::VecDeque<String>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

/// Recent bar moves and usable-area changes, for the diagnostics file.
fn log_layout(line: String) {
    if let Ok(mut l) = LAYOUT_LOG.lock() {
        if l.len() >= 40 {
            l.pop_front();
        }
        l.push_back(format!(
            "{} {line}",
            chrono::Local::now().format("%H:%M:%S%.3f")
        ));
    }
}

/// Slides the bar: 0.0 away, 1.0 fully shown.
pub fn set_reveal(f: f32) {
    REVEAL.store(
        (f.clamp(0.0, 1.0) * 1000.0).round() as u32,
        Ordering::SeqCst,
    );
    place_window();
}

pub fn auto_hide() -> bool {
    AUTO_HIDE.load(Ordering::SeqCst)
}

fn primary_monitor() -> Option<RECT> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info)
            .as_bool()
            .then_some(info.rcMonitor)
    }
}

/// The bar window's rectangle and the top of the strip it reserves.
fn geometry(hwnd: HWND) -> Option<(RECT, i32)> {
    let m = primary_monitor()?;
    let scale = unsafe { GetDpiForWindow(hwnd).max(96) } as f32 / 96.0;
    let px = |v: f32| (v * scale).round() as i32;
    let height = px(BAR_HEIGHT_LOGICAL.load(Ordering::SeqCst) as f32);
    let dock = DOCK.load(Ordering::SeqCst);
    let (left, width, margin) = if dock {
        let w = px(DOCK_W.load(Ordering::SeqCst) as f32).min(m.right - m.left);
        (m.left + (m.right - m.left - w) / 2, w, px(DOCK_MARGIN))
    } else {
        (m.left, m.right - m.left, 0)
    };
    let shown_top = m.bottom - margin - height;
    let hidden_top = m.bottom - EDGE_STRIP;
    let reveal = REVEAL.load(Ordering::SeqCst) as f32 / 1000.0;
    let top = hidden_top + ((shown_top - hidden_top) as f32 * reveal).round() as i32;
    let rect = RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    // Auto-hide reserves nothing; otherwise everything down to the bar (and
    // its margin) is the bar's.
    let reserve_top = if AUTO_HIDE.load(Ordering::SeqCst) {
        m.bottom
    } else {
        shown_top
    };
    Some((rect, reserve_top))
}

/// Moves the bar window to where it belongs now (no screen-space changes).
fn place_window() {
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    let Some((r, _)) = geometry(hwnd) else { return };
    unsafe {
        // Only move and size it. Re-raising the bar on every move put it above
        // things that belong on top of it: tooltips, the Snipping Tool's
        // overlay. It's made always-on-top once, and full-screen apps lower it.
        let _ = SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
    shape_window(hwnd, r.right - r.left, r.bottom - r.top);
}

/// A floating dock gets rounded ends; the full-width bar is a plain rectangle.
fn shape_window(hwnd: HWND, w: i32, h: i32) {
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn, HRGN};
    let key = if DOCK.load(Ordering::SeqCst) {
        ((w as u32) << 16) | (h as u32 & 0xFFFF)
    } else {
        0
    };
    if SHAPED.swap(key, Ordering::SeqCst) == key {
        return;
    }
    unsafe {
        if key == 0 {
            SetWindowRgn(hwnd, Some(HRGN::default()), true);
        } else {
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            let d = (DOCK_RADIUS * 2.0 * scale).round() as i32;
            // Windows owns the region once it's set.
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
            SetWindowRgn(hwnd, Some(rgn), true);
        }
    }
}

/// Reserves the bottom strip of the primary monitor and moves the bar into it.
pub fn position_appbar() {
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    let (Some(m), Some((_, reserve_top))) = (primary_monitor(), geometry(hwnd)) else {
        return;
    };
    unsafe {
        let mut data = abd(hwnd);
        data.uEdge = ABE_BOTTOM;
        data.rc = RECT {
            left: m.left,
            top: reserve_top,
            right: m.right,
            bottom: m.bottom,
        };
        appbar_msg(ABM_QUERYPOS, &mut data);
        data.rc.top = reserve_top;
        data.rc.bottom = m.bottom;
        appbar_msg(ABM_SETPOS, &mut data);
    }
    // Place the bar from our own numbers. The app-bar reply above can't be
    // trusted while Resobar hosts the tray: those requests then reach
    // Resobar's tray window first and don't make it back intact.
    place_window();
    fit_work_area();
}

/// Puts the bar back where it belongs if anything moved or resized it,
/// then checks the usable area. Runs on the guard timer.
pub fn keep_docked() {
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || FULLSCREEN.load(Ordering::SeqCst)
            || RESIZING.load(Ordering::SeqCst)
        {
            return;
        }
        let mut bar = RECT::default();
        let Some((want, _)) = geometry(hwnd) else {
            return;
        };
        if GetWindowRect(hwnd, &mut bar).is_err() {
            return;
        }
        if bar != want {
            position_appbar();
            return;
        }
    }
    fit_work_area();
}

/// Bar and usable-area rectangles, for the diagnostics file.
pub fn layout_report() -> String {
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    unsafe {
        let mut bar = RECT::default();
        let _ = GetWindowRect(hwnd, &mut bar);
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let f = |r: RECT| format!("{},{} - {},{}", r.left, r.top, r.right, r.bottom);
        let log = LAYOUT_LOG
            .lock()
            .map(|l| l.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        format!(
            "monitor {}\nwork area {}\nbar {}\nbar height (logical) {}\ndpi {}\nrecent changes:\n{}\n",
            f(info.rcMonitor),
            f(info.rcWork),
            f(bar),
            BAR_HEIGHT_LOGICAL.load(Ordering::SeqCst),
            GetDpiForWindow(hwnd),
            log
        )
    }
}

/// Makes the screen's usable area end exactly at the top of the bar, so
/// maximized windows neither slide under it nor leave a gap. Cheap when
/// nothing needs changing; called after every move and on a timer.
pub fn fit_work_area() {
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let Some((_, reserve_top)) = geometry(hwnd) else {
            return;
        };
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let m = info.rcMonitor;
        let want = RECT {
            left: m.left,
            top: m.top,
            right: m.right,
            bottom: reserve_top,
        };
        if info.rcWork == want || reserve_top <= m.top {
            return;
        }
        if !work_area_change_allowed() {
            return;
        }
        log_layout(format!(
            "usable area bottom {} -> {}",
            info.rcWork.bottom, want.bottom
        ));
        let mut area = want;
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut area as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        // Tell everyone without waiting on them: a busy or hung app must
        // never hold up the bar.
        let _ = windows::Win32::UI::WindowsAndMessaging::SendNotifyMessageW(
            windows::Win32::UI::WindowsAndMessaging::HWND_BROADCAST,
            windows::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE,
            WPARAM(SPI_SETWORKAREA.0 as usize),
            LPARAM(0),
        );
        refit_maximized(want);
    }
}

/// Resizes maximized windows on the primary monitor to the new usable area.
fn refit_maximized(area: RECT) {
    unsafe extern "system" fn each(h: HWND, lparam: LPARAM) -> BOOL {
        let area = &*(lparam.0 as *const RECT);
        if IsWindowVisible(h).as_bool() && IsZoomed(h).as_bool() {
            let m = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if m == primary {
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                // Maximized windows hang a few pixels past the area on each side
                // (their invisible resize borders); keep that overhang.
                let pad = (area.left - r.left).max(0);
                // Async: the app resizes in its own time, so a busy one
                // (a big browser window) can't freeze the bar.
                let _ = SetWindowPos(
                    h,
                    None,
                    area.left - pad,
                    area.top - pad,
                    area.right - area.left + pad * 2,
                    area.bottom - area.top + pad * 2,
                    SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_ASYNCWINDOWPOS,
                );
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&area as *const RECT as isize));
    }
}

/// Unregisters the app bar so the screen space is released.
pub fn release_appbar() {
    let hwnd = hwnd_from(BAR_HWND.swap(0, Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let mut data = abd(hwnd);
        appbar_msg(ABM_REMOVE, &mut data);
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const MA_NOACTIVATE: isize = 3;
    const WM_STYLECHANGING: u32 = 0x007C;
    if SHELLHOOK.get().is_some_and(|m| *m == msg) {
        if let Some(f) = ON_SHELL.get() {
            f((wparam.0 & 0xFFFF) as u32, lparam.0);
        }
        return LRESULT(0);
    }
    // Windows tells every window when the wallpaper changes.
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SPI_SETDESKWALLPAPER: usize = 0x0014;
    if msg == WM_SETTINGCHANGE && wparam.0 == SPI_SETDESKWALLPAPER {
        if let Some(f) = ON_WALLPAPER.get() {
            f();
        }
    }
    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const SPI_SETWORKAREA: usize = 0x002F;
    const WM_POWERBROADCAST: u32 = 0x0218;
    const PBT_APMRESUMESUSPEND: usize = 0x0007;
    const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
    let display = msg == WM_DISPLAYCHANGE
        || (msg == WM_SETTINGCHANGE && wparam.0 == SPI_SETWORKAREA)
        || (msg == WM_POWERBROADCAST
            && (wparam.0 == PBT_APMRESUMESUSPEND || wparam.0 == PBT_APMRESUMEAUTOMATIC));
    if display {
        if let Some(f) = ON_DISPLAY.get().copied() {
            // After this message is handled, so Windows has settled.
            let _ = slint::invoke_from_event_loop(f);
        }
    }
    // The pointer coming onto and leaving the bar (for auto-hide).
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_MOUSELEAVE: u32 = 0x02A3;
    if msg == WM_MOUSEMOVE && !HOVERING.swap(true, Ordering::SeqCst) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
        };
        let mut t = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = unsafe { TrackMouseEvent(&mut t) };
        let _ = unsafe { KillTimer(Some(hwnd), COARSE_TIMER) };
        fine_timers(true);
        if let Some(f) = ON_HOVER.get().copied() {
            let _ = slint::invoke_from_event_loop(move || f(true));
        }
    }
    if msg == WM_MOUSELEAVE && HOVERING.swap(false, Ordering::SeqCst) {
        // Keep the fine clock a little longer, for the animations that
        // follow (icons settling, the bar sliding away).
        let _ = unsafe { SetTimer(Some(hwnd), COARSE_TIMER, 1500, None) };
        if let Some(f) = ON_HOVER.get().copied() {
            let _ = slint::invoke_from_event_loop(move || f(false));
        }
    }
    // Clicking the bar never takes focus from the app (or popup) you're in.
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE);
    }
    // Keep the bar's no-focus / tool-window styles even if the window
    // library rewrites the styles later.
    if msg == WM_STYLECHANGING && wparam.0 as i32 == GWL_EXSTYLE.0 {
        let ss = lparam.0 as *mut STYLESTRUCT;
        if let Some(ss) = unsafe { ss.as_mut() } {
            ss.styleNew =
                (ss.styleNew | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) & !WS_EX_APPWINDOW.0;
        }
    }
    if msg == APPBAR_CALLBACK {
        match wparam.0 as u32 {
            x if x == ABN_POSCHANGED => position_appbar(),
            x if x == ABN_FULLSCREENAPP => {
                // A full-screen app (game, video) opened or closed: get out of its way.
                FULLSCREEN.store(lparam.0 != 0, Ordering::SeqCst);
                let z = if lparam.0 != 0 {
                    HWND_BOTTOM
                } else {
                    HWND_TOPMOST
                };
                let _ = SetWindowPos(
                    hwnd,
                    Some(z),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            _ => {}
        }
        return LRESULT(0);
    }
    if Some(&msg) == TASKBAR_CREATED.get() {
        // Explorer restarted and brought its taskbar back.
        keep_windows_taskbar_hidden();
        position_appbar();
    }
    const WM_TIMER: u32 = 0x0113;
    if msg == WM_TIMER && wparam.0 == COARSE_TIMER {
        let _ = KillTimer(Some(hwnd), COARSE_TIMER);
        if !HOVERING.load(Ordering::SeqCst) {
            fine_timers(false);
        }
        return LRESULT(0);
    }
    const WM_PAINT: u32 = 0x000F;
    if msg == WM_PAINT {
        // The bar draws itself here: time each frame for the diagnostics.
        let t0 = std::time::Instant::now();
        let r = DefSubclassProc(hwnd, msg, wparam, lparam);
        note_frame(t0, t0.elapsed());
        return r;
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

// ---------------------------------------------------------------------------
// A fine system clock while the pointer is on the bar
// ---------------------------------------------------------------------------

/// The bar's timer for going back to Windows' normal clock after the pointer leaves.
const COARSE_TIMER: usize = 0x5EB0;
static FINE: AtomicBool = AtomicBool::new(false);

/// Windows normally wakes a waiting program on a 15.6 ms clock, so the bar's
/// frames came 30 to 80 ms apart and hover animations stuttered (a shown
/// tooltip kept it fine, which is why gliding between tooltips was smooth).
/// While the pointer is on the bar, ask for a 1 ms clock instead.
pub fn fine_timers(on: bool) {
    use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
    if FINE.swap(on, Ordering::SeqCst) == on {
        return;
    }
    unsafe {
        if on {
            timeBeginPeriod(1);
        } else {
            timeEndPeriod(1);
        }
    }
}

// ---------------------------------------------------------------------------
// Frame timing (diagnostics)
// ---------------------------------------------------------------------------

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

thread_local! {
    /// When each recent bar frame started, and how long it took to draw.
    static FRAMES: RefCell<VecDeque<(Instant, Duration)>> =
        RefCell::new(VecDeque::with_capacity(1024));
    /// Recent moments the pointer moved onto an icon, and what was going on.
    static MARKS: RefCell<VecDeque<(Instant, &'static str)>> =
        RefCell::new(VecDeque::with_capacity(32));
}

fn note_frame(at: Instant, took: Duration) {
    FRAMES.with(|f| {
        let mut f = f.borrow_mut();
        if f.len() == 1024 {
            f.pop_front();
        }
        f.push_back((at, took));
    });
}

/// Notes that the pointer just moved onto something on the bar.
pub fn mark_hover(what: &'static str) {
    MARKS.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() == 24 {
            m.pop_front();
        }
        m.push_back((Instant::now(), what));
    });
}

/// How smoothly the bar drew after each recent hover, for the diagnostics.
pub fn frame_report() -> String {
    let frames: Vec<_> = FRAMES.with(|f| f.borrow().iter().copied().collect());
    let marks: Vec<_> = MARKS.with(|m| m.borrow().iter().copied().collect());
    let now = Instant::now();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut out = String::new();
    for (i, &(at, what)) in marks.iter().enumerate() {
        // Up to 200 ms, or until the next hover.
        let mut end = at + Duration::from_millis(200);
        if let Some(&(next, _)) = marks.get(i + 1) {
            end = end.min(next);
        }
        let inside: Vec<_> = frames
            .iter()
            .filter(|(t, _)| *t >= at && *t < end)
            .copied()
            .collect();
        let mut gap = Duration::ZERO;
        let mut last = at;
        for (t, _) in &inside {
            gap = gap.max(*t - last);
            last = *t;
        }
        gap = gap.max(end.min(now) - last);
        let draw_max = inside.iter().map(|(_, d)| *d).max().unwrap_or_default();
        let draw_avg = if inside.is_empty() {
            Duration::ZERO
        } else {
            inside.iter().map(|(_, d)| *d).sum::<Duration>() / inside.len() as u32
        };
        out.push_str(&format!(
            "{:>6.1} s ago  {:<12} window {:>3.0} ms  frames {:>3}  longest gap {:>5.1} ms  draw avg {:>4.1} max {:>5.1} ms\n",
            (now - at).as_secs_f64(),
            what,
            ms(end - at),
            inside.len(),
            ms(gap),
            ms(draw_avg),
            ms(draw_max),
        ));
    }
    if out.is_empty() {
        out.push_str("(no hovers yet)\n");
    }
    out
}

/// Asks Windows never to slow Resobar down to save power. The bar is part of
/// the desktop, always on screen, and its animations stutter on a throttled
/// (efficiency-mode) process. Returns whether Windows accepted.
pub fn opt_out_of_power_throttling() -> bool {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE,
    };
    // Also keep the precise timers Windows may otherwise ignore for us.
    const IGNORE_TIMER_RESOLUTION: u32 = 0x4;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | IGNORE_TIMER_RESOLUTION,
        StateMask: 0,
    };
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok()
    }
}

/// Resobar's own memory and CPU use, for the diagnostics file.
pub fn resource_report() -> String {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let me = GetCurrentProcess();
        let mut mem = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let _ = GetProcessMemoryInfo(
            me,
            &mut mem as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            mem.cb,
        );
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let _ = GetProcessTimes(me, &mut c, &mut e, &mut k, &mut u);
        let secs = |f: FILETIME| {
            ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000_000.0
        };
        let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
        format!(
            "memory in use (working set) {:.1} MB\nprivate memory {:.1} MB\nCPU time since start {:.1} s\n",
            mb(mem.WorkingSetSize),
            mb(mem.PrivateUsage),
            secs(k) + secs(u)
        )
    }
}

// ---------------------------------------------------------------------------
// Pointer on the bar (auto-hide) and blur behind it
// ---------------------------------------------------------------------------

static HOVERING: AtomicBool = AtomicBool::new(false);
static ON_HOVER: OnceLock<fn(bool)> = OnceLock::new();

/// Calls `f(true)` when the pointer comes onto the bar and `f(false)` when it
/// leaves (on the UI thread).
pub fn on_bar_hover(f: fn(bool)) {
    let _ = ON_HOVER.set(f);
}

/// True while the pointer is on the bar.
pub fn bar_hovered() -> bool {
    HOVERING.load(Ordering::SeqCst)
}

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient: u32,
    animation: u32,
}

#[repr(C)]
struct CompositionData {
    attribute: u32,
    data: *mut core::ffi::c_void,
    size: usize,
}

/// Has Windows blur whatever is behind the bar (on) or not (off). Resobar
/// draws its own tint on top, so the blur itself is left untinted.
pub fn set_blur(on: bool) {
    set_blur_on(BAR_HWND.load(Ordering::SeqCst), on);
}

/// The same blur behind any of Resobar's windows (the popups, in a glass theme).
pub fn set_blur_on(h: isize, on: bool) {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let hwnd = hwnd_from(h);
    if hwnd.0.is_null() {
        return;
    }
    type SetWca = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else {
            return;
        };
        let Some(f) = GetProcAddress(user32, windows::core::s!("SetWindowCompositionAttribute"))
        else {
            return;
        };
        let set: SetWca = std::mem::transmute(f);
        // 3 = blur behind; 0 = off. The tint (AABBGGRR) is almost clear.
        let mut policy = AccentPolicy {
            state: if on { 3 } else { 0 },
            flags: 0,
            gradient: 0x0100_0000,
            animation: 0,
        };
        let mut data = CompositionData {
            attribute: 19, // WCA_ACCENT_POLICY
            data: &mut policy as *mut AccentPolicy as *mut _,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = set(hwnd, &mut data);
    }
}
