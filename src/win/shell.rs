//! Taking over from the Windows taskbar, and giving control back.
//!
//! Take-over: switch the Windows taskbar to auto-hide (which frees its strip of
//! the screen), hide its window, then register our own window as an "app bar"
//! along the bottom edge so maximized windows stop above it.
//!
//! Restore does the reverse. It is idempotent and is also run by the watchdog
//! process if we crash, and by `resobar.exe --restore`.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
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
    IsWindowVisible, IsZoomed, RegisterWindowMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, GWL_EXSTYLE, HWND_BOTTOM, HWND_TOPMOST, SPIF_SENDCHANGE,
    SPI_SETWORKAREA, STYLESTRUCT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOW, WM_USER, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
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
        let prev = SHAppBarMessage(ABM_GETSTATE, &mut data) as u32;
        data.lParam = LPARAM(ABS_AUTOHIDE as isize);
        SHAppBarMessage(ABM_SETSTATE, &mut data);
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
                SHAppBarMessage(ABM_SETSTATE, &mut data);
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
            SHAppBarMessage(ABM_SETSTATE, &mut data);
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
        SHAppBarMessage(ABM_NEW, &mut data);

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
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let height = (height_logical * dpi as f32 / 96.0).round() as i32;
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let m = info.rcMonitor;
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            m.left,
            m.bottom - height,
            m.right - m.left,
            height,
            SWP_NOACTIVATE,
        );
    }
}

/// Reserves the bottom strip of the primary monitor and moves the bar into it.
pub fn position_appbar() {
    let hwnd = hwnd_from(BAR_HWND.load(Ordering::SeqCst));
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let height =
            (BAR_HEIGHT_LOGICAL.load(Ordering::SeqCst) as f32 * dpi as f32 / 96.0).round() as i32;

        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let m = info.rcMonitor;

        let mut data = abd(hwnd);
        data.uEdge = ABE_BOTTOM;
        data.rc = RECT {
            left: m.left,
            top: m.bottom - height,
            right: m.right,
            bottom: m.bottom,
        };
        SHAppBarMessage(ABM_QUERYPOS, &mut data);
        data.rc.top = data.rc.bottom - height;
        SHAppBarMessage(ABM_SETPOS, &mut data);

        // Place the bar from our own numbers. The app-bar reply above can't be
        // trusted while Resobar hosts the tray: those requests then reach
        // Resobar's tray window first and don't make it back intact.
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            m.left,
            m.bottom - height,
            m.right - m.left,
            height,
            SWP_NOACTIVATE,
        );
    }
    fit_work_area();
}

/// Puts the bar back on the bottom edge if anything moved or resized it,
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
        let dpi = GetDpiForWindow(hwnd).max(96);
        let height =
            (BAR_HEIGHT_LOGICAL.load(Ordering::SeqCst) as f32 * dpi as f32 / 96.0).round() as i32;
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut bar = RECT::default();
        if !GetMonitorInfoW(monitor, &mut info).as_bool() || GetWindowRect(hwnd, &mut bar).is_err()
        {
            return;
        }
        let m = info.rcMonitor;
        let want = RECT {
            left: m.left,
            top: m.bottom - height,
            right: m.right,
            bottom: m.bottom,
        };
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
        format!(
            "monitor {}\nwork area {}\nbar {}\nbar height (logical) {}\ndpi {}\n",
            f(info.rcMonitor),
            f(info.rcWork),
            f(bar),
            BAR_HEIGHT_LOGICAL.load(Ordering::SeqCst),
            GetDpiForWindow(hwnd)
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
        let mut bar = RECT::default();
        if GetWindowRect(hwnd, &mut bar).is_err() || !IsWindowVisible(hwnd).as_bool() {
            return;
        }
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
            bottom: bar.top,
        };
        if info.rcWork == want || bar.top <= m.top {
            return;
        }
        let mut area = want;
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut area as *mut RECT as *mut _),
            SPIF_SENDCHANGE,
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
                let _ = SetWindowPos(
                    h,
                    None,
                    area.left - pad,
                    area.top - pad,
                    area.right - area.left + pad * 2,
                    area.bottom - area.top + pad * 2,
                    SWP_NOZORDER | SWP_NOACTIVATE,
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
        SHAppBarMessage(ABM_REMOVE, &mut data);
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
    DefSubclassProc(hwnd, msg, wparam, lparam)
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
