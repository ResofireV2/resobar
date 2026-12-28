//! Sees mouse clicks anywhere on screen while a popup is open, so a click
//! outside it closes it even if the popup never had focus. Installed only
//! while a popup is showing.

use std::cell::Cell;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, MSLLHOOKSTRUCT, WH_MOUSE_LL,
};

const WM_LBUTTONDOWN: usize = 0x0201;
const WM_RBUTTONDOWN: usize = 0x0204;
const WM_MBUTTONDOWN: usize = 0x0207;
const WM_XBUTTONDOWN: usize = 0x020B;

type OnClick = fn(i32, i32);

thread_local! {
    static HOOK: Cell<Option<HHOOK>> = const { Cell::new(None) };
    static ON_CLICK: Cell<Option<OnClick>> = const { Cell::new(None) };
}

unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && matches!(
            wparam.0,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        )
    {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if let Some(f) = ON_CLICK.with(Cell::get) {
            let (x, y) = (info.pt.x, info.pt.y);
            // Keep the hook quick: handle the click after it's on its way.
            slint::Timer::single_shot(std::time::Duration::ZERO, move || f(x, y));
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Starts watching clicks (no-op if already watching). Call on the UI thread.
pub fn start(on_click: OnClick) {
    ON_CLICK.with(|c| c.set(Some(on_click)));
    if HOOK.with(Cell::get).is_some() {
        return;
    }
    if let Ok(h) = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(callback), None, 0) } {
        HOOK.with(|c| c.set(Some(h)));
    }
}

pub fn stop() {
    if let Some(h) = HOOK.with(|c| c.take()) {
        unsafe {
            let _ = UnhookWindowsHookEx(h);
        }
    }
}
