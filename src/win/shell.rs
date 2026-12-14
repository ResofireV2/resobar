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

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    DefSubclassProc, SHAppBarMessage, SetWindowSubclass, ABE_BOTTOM, ABM_GETSTATE, ABM_NEW,
    ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE, ABN_FULLSCREENAPP, ABN_POSCHANGED,
    APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindowVisible,
    RegisterWindowMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_BOTTOM,
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW, WM_USER,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

const ABS_AUTOHIDE: u32 = 0x1;
const APPBAR_CALLBACK: u32 = WM_USER + 0x101;

static BAR_HWND: AtomicIsize = AtomicIsize::new(0);
/// Bar height in logical pixels (scaled by the monitor's DPI when applied).
static BAR_HEIGHT_LOGICAL: AtomicU32 = AtomicU32::new(0);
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
    BAR_HEIGHT_LOGICAL.store(height_logical.round() as u32, Ordering::SeqCst);
    position_appbar();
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

        let r = data.rc;
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE,
        );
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
    if msg == APPBAR_CALLBACK {
        match wparam.0 as u32 {
            x if x == ABN_POSCHANGED => position_appbar(),
            x if x == ABN_FULLSCREENAPP => {
                // A full-screen app (game, video) opened or closed: get out of its way.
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
