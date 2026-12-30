//! Sees mouse clicks anywhere on screen while a popup is open, so a click
//! outside it closes it even if the popup never had focus. Installed only
//! while a popup is showing.
//!
//! The hook runs on its own thread: Windows makes every mouse event in the
//! system wait for a low-level hook, so it must never sit behind the UI.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_MOUSE_LL, WM_QUIT, WM_USER,
};

const WM_LBUTTONDOWN: usize = 0x0201;
const WM_RBUTTONDOWN: usize = 0x0204;
const WM_MBUTTONDOWN: usize = 0x0207;
const WM_XBUTTONDOWN: usize = 0x020B;

type OnClick = fn(i32, i32);

static ON_CLICK: OnceLock<OnClick> = OnceLock::new();
/// The hook thread's id while it runs (0: not running).
static THREAD: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && matches!(
            wparam.0,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        )
    {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if let Some(f) = ON_CLICK.get().copied() {
            let (x, y) = (info.pt.x, info.pt.y);
            // Hand the click to the UI thread and return at once.
            let _ = slint::invoke_from_event_loop(move || f(x, y));
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Starts watching clicks (no-op if already watching). Call on the UI thread.
pub fn start(on_click: OnClick) {
    let _ = ON_CLICK.set(on_click);
    if THREAD.load(Ordering::SeqCst) != 0 {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("resobar-mouse".into())
        .spawn(move || unsafe {
            // Make sure this thread has a message queue before anyone posts to it.
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
            let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(callback), None, 0).ok();
            let _ = tx.send(GetCurrentThreadId());
            if let Some(hook) = hook {
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
                let _ = UnhookWindowsHookEx(hook);
            }
        });
    if spawned.is_ok() {
        if let Ok(id) = rx.recv_timeout(std::time::Duration::from_secs(1)) {
            THREAD.store(id, Ordering::SeqCst);
        }
    }
}

pub fn stop() {
    let id = THREAD.swap(0, Ordering::SeqCst);
    if id != 0 {
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}
