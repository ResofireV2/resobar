//! The Windows key opens Resobar's launcher instead of the Start menu.
//!
//! A low-level keyboard hook watches the Windows key. A tap on its own (no
//! other key pressed while it was down) opens the launcher. Combinations like
//! Win+E or Win+Shift+S are left completely alone.
//!
//! To stop Windows from also opening its Start menu on the tap, we hold back
//! the Windows key's release and replay it right after a harmless, unassigned
//! key (0xE8). Windows then sees "Win + some key" and treats it as a shortcut,
//! not a tap. (The same trick AutoHotkey uses.)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_LWIN, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, SetWindowsHookExW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static OTHER_KEY: AtomicBool = AtomicBool::new(false);
static ON_TAP: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

const MASK_KEY: u16 = 0xE8;

pub fn spawn(on_tap: impl Fn() + Send + Sync + 'static) {
    let _ = ON_TAP.set(Box::new(on_tap));
    std::thread::spawn(|| unsafe {
        if SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0).is_err() {
            eprintln!("Couldn't install the Windows key hook.");
            return;
        }
        // Low-level hooks need a message loop on the thread that installed them.
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
    });
}

fn key(vk: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = k.flags.0 & LLKHF_INJECTED.0 != 0;
        if !injected {
            let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
            let vk = k.vkCode as u16;
            let is_win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
            if is_win {
                if down {
                    if !WIN_DOWN.swap(true, Ordering::SeqCst) {
                        OTHER_KEY.store(false, Ordering::SeqCst);
                    }
                } else {
                    let was_down = WIN_DOWN.swap(false, Ordering::SeqCst);
                    if was_down && !OTHER_KEY.load(Ordering::SeqCst) {
                        // A lone tap: mask it, replay the release, open the launcher.
                        let inputs = [
                            key(MASK_KEY, KEYBD_EVENT_FLAGS(0)),
                            key(MASK_KEY, KEYEVENTF_KEYUP),
                            key(vk, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY),
                        ];
                        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
                        if let Some(f) = ON_TAP.get() {
                            f();
                        }
                        return LRESULT(1); // swallow the original release
                    }
                }
            } else if down && WIN_DOWN.load(Ordering::SeqCst) {
                OTHER_KEY.store(true, Ordering::SeqCst);
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}
