//! Plumbing for the launcher, All apps and menu windows: styling, placing them
//! on screen, giving them keyboard focus, and closing them when you click
//! somewhere else.

use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE,
    HWND_TOPMOST, SWP_NOACTIVATE, WA_INACTIVE, WM_ACTIVATE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

/// Called (on the UI thread) when one of our popups loses activation:
/// (popup that lost it, window that gained it or 0).
type Deactivated = fn(isize, isize);
static ON_DEACTIVATE: OnceLock<Deactivated> = OnceLock::new();

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

pub fn set_deactivate_handler(f: Deactivated) {
    let _ = ON_DEACTIVATE.set(f);
}

/// Popups set up from now on get blur behind them (a glass theme).
static GLASS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_glass(on: bool) {
    GLASS.store(on, std::sync::atomic::Ordering::SeqCst);
}

static BORDER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x2A3042);

/// The popups' edge color (for popups set up from now on).
pub fn set_border_color(c: (u8, u8, u8)) {
    BORDER.store(
        (c.0 as u32) << 16 | (c.1 as u32) << 8 | c.2 as u32,
        std::sync::atomic::Ordering::SeqCst,
    );
}

pub fn border_color() -> (u8, u8, u8) {
    let v = BORDER.load(std::sync::atomic::Ordering::SeqCst);
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Recolors the thin edge Windows draws around a popup.
pub fn set_border(h: isize, border: (u8, u8, u8)) {
    let colorref: u32 = border.0 as u32 | (border.1 as u32) << 8 | (border.2 as u32) << 16;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd(h),
            DWMWA_BORDER_COLOR,
            &colorref as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// One-time setup: no taskbar/Alt+Tab entry, rounded corners with a subtle
/// border (Windows 11), and click-away detection.
pub fn prepare(h: isize, border: (u8, u8, u8)) {
    unsafe {
        let w = hwnd(h);
        let ex = GetWindowLongPtrW(w, GWL_EXSTYLE);
        SetWindowLongPtrW(
            w,
            GWL_EXSTYLE,
            (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize),
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            w,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );
        let colorref: u32 = border.0 as u32 | (border.1 as u32) << 8 | (border.2 as u32) << 16;
        let _ = DwmSetWindowAttribute(
            w,
            DWMWA_BORDER_COLOR,
            &colorref as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = SetWindowSubclass(w, Some(subclass_proc), 2, 0);
        if GLASS.load(std::sync::atomic::Ordering::SeqCst) {
            crate::win::shell::set_blur_on(h, true);
        }
    }
}

unsafe extern "system" fn subclass_proc(
    h: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // Stay a tool window (off taskbars and Alt+Tab) even when the window
    // library rewrites the styles on show.
    const WM_STYLECHANGING: u32 = 0x007C;
    if msg == WM_STYLECHANGING
        && wparam.0 as i32 == windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE.0
    {
        let ss = lparam.0 as *mut windows::Win32::UI::WindowsAndMessaging::STYLESTRUCT;
        if let Some(ss) = unsafe { ss.as_mut() } {
            ss.styleNew = (ss.styleNew | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
        }
    }
    if msg == WM_ACTIVATE && (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
        let (lost, gained) = (h.0 as isize, lparam.0);
        if let Some(f) = ON_DEACTIVATE.get().copied() {
            // Run after this message is done, not in the middle of it.
            let _ = slint::invoke_from_event_loop(move || f(lost, gained));
        }
    }
    DefSubclassProc(h, msg, wparam, lparam)
}

/// DPI scale of the primary monitor (via the bar window).
pub fn scale(bar: isize) -> f32 {
    unsafe { GetDpiForWindow(hwnd(bar)).max(96) as f32 / 96.0 }
}

pub fn window_rect(h: isize) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd(h), &mut r);
    }
    r
}

/// Usable area of the primary monitor (excludes the bar).
pub fn work_area() -> RECT {
    unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(m, &mut info);
        info.rcWork
    }
}

pub fn monitor_area() -> RECT {
    unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(m, &mut info);
        info.rcMonitor
    }
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// Moves and sizes a popup (physical pixels) and keeps it above everything.
pub fn place(h: isize, x: i32, y: i32, w: i32, height: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd(h), Some(HWND_TOPMOST), x, y, w, height, SWP_NOACTIVATE);
    }
}

/// Moves a window off screen without changing its size, so the next time it
/// shows it doesn't have to be resized and laid out again.
pub fn park(h: isize) {
    unsafe {
        let _ = SetWindowPos(
            hwnd(h),
            Some(HWND_TOPMOST),
            -32000,
            -32000,
            0,
            0,
            SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
        );
    }
}

thread_local! {
    static FOCUSED_AT: std::cell::Cell<Option<(isize, std::time::Instant)>> =
        const { std::cell::Cell::new(None) };
}

/// True if `h` was opened (given focus) within the last moment. Focus often
/// bounces back to the previous window right after a popup appears; that
/// shouldn't count as clicking away.
pub fn just_opened(h: isize) -> bool {
    FOCUSED_AT.with(|f| {
        matches!(f.get(), Some((w, t)) if w == h && t.elapsed() < std::time::Duration::from_millis(450))
    })
}

/// Gives a popup keyboard focus, even when another app is in front.
/// Windows normally refuses that unless we just received input, so we briefly
/// share input state with the current foreground app.
pub fn focus(h: isize) {
    FOCUSED_AT.with(|f| f.set(Some((h, std::time::Instant::now()))));
    focus_now(h);
}

fn focus_now(h: isize) {
    unsafe {
        let w = hwnd(h);
        let fg = GetForegroundWindow();
        let me = GetCurrentThreadId();
        let other = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let attach = other != 0 && other != me;
        if attach {
            let _ = AttachThreadInput(me, other, true);
        }
        let _ = BringWindowToTop(w);
        let _ = SetForegroundWindow(w);
        let _ = SetActiveWindow(w);
        let _ = SetFocus(Some(w));
        if attach {
            let _ = AttachThreadInput(me, other, false);
        }
    }
}

/// Takes focus back after a bounce, without restarting the grace period.
pub fn refocus(h: isize) {
    focus_now(h);
}

/// True if (x, y) is inside window `h` and it's showing.
pub fn contains(h: isize, x: i32, y: i32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible};
    unsafe {
        let w = hwnd(h);
        let mut r = RECT::default();
        IsWindowVisible(w).as_bool()
            && GetWindowRect(w, &mut r).is_ok()
            && x >= r.left
            && x < r.right
            && y >= r.top
            && y < r.bottom
    }
}

/// Process of the window under (x, y), and whether that window is a menu or
/// other pop-up (rather than an app's main window).
pub fn under(x: i32, y: i32) -> (u32, bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetClassNameW, GetWindowLongW, GetWindowThreadProcessId, WindowFromPoint,
        GA_ROOT, GWL_STYLE, WS_POPUP,
    };
    unsafe {
        let w = WindowFromPoint(POINT { x, y });
        if w.0.is_null() {
            return (0, false);
        }
        let root = GetAncestor(w, GA_ROOT);
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, Some(&mut pid));
        let mut class = [0u16; 32];
        let n = GetClassNameW(root, &mut class) as usize;
        let is_menu = String::from_utf16_lossy(&class[..n]) == "#32768";
        let popup = GetWindowLongW(root, GWL_STYLE) as u32 & WS_POPUP.0 != 0;
        (pid, is_menu || popup)
    }
}

/// True if `pid` is `owner` or one of its helper processes. Steam, for one,
/// draws its tray menu in steamwebhelper.exe, a child of steam.exe.
pub fn in_family(pid: u32, owner: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    if pid == 0 || owner == 0 {
        return false;
    }
    if pid == owner {
        return true;
    }
    let mut parents = std::collections::HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                parents.insert(e.th32ProcessID, e.th32ParentProcessID);
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    let mut cur = pid;
    for _ in 0..6 {
        match parents.get(&cur) {
            Some(&p) if p == owner => return true,
            Some(&p) if p != 0 && p != cur => cur = p,
            _ => return false,
        }
    }
    false
}

/// Process of the foreground window.
pub fn foreground_pid() -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
    }
    pid
}

/// Sets up the tooltip window: a tool window that never takes focus and
/// lets the mouse through.
pub fn prepare_tip(h: isize, border: (u8, u8, u8)) {
    prepare(h, border);
    unsafe {
        let w = hwnd(h);
        let ex = GetWindowLongPtrW(w, GWL_EXSTYLE);
        SetWindowLongPtrW(
            w,
            GWL_EXSTYLE,
            ex | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE.0 as isize,
        );
        let _ = SetWindowSubclass(w, Some(tip_proc), 3, 0);
    }
}

unsafe extern "system" fn tip_proc(
    h: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    const WM_NCHITTEST: u32 = 0x0084;
    const HTTRANSPARENT: isize = -1;
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const MA_NOACTIVATE: isize = 3;
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
        _ => unsafe { DefSubclassProc(h, msg, wparam, lparam) },
    }
}
