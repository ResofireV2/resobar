//! Window events: Windows calls us when a window opens, closes, shows, hides,
//! minimizes or comes to the front, so the bar doesn't have to keep checking.

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, GA_ROOT, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

thread_local! {
    static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
    static ON_EVENT: Cell<Option<fn()>> = const { Cell::new(None) };
}

unsafe extern "system" fn callback(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.0.is_null() {
        return;
    }
    // Only whole top-level windows; skip controls, carets, menus and the like.
    if event != EVENT_SYSTEM_FOREGROUND {
        if id_object != 0 || id_child != 0 {
            return;
        }
        if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
            return;
        }
    }
    // Browsers, Steam and the like open and close invisible tooltip and menu
    // windows all the time. Only windows that are, or could be, on the bar matter.
    let relevant = match event {
        EVENT_SYSTEM_FOREGROUND => true,
        EVENT_OBJECT_CREATE | EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED => {
            crate::win::apps::listed(hwnd.0 as isize) || crate::win::apps::could_list(hwnd)
        }
        // Destroyed, hidden, cloaked, minimized or restored.
        _ => crate::win::apps::listed(hwnd.0 as isize),
    };
    if !relevant {
        return;
    }
    if let Some(f) = ON_EVENT.with(Cell::get) {
        f();
    }
}

/// Starts listening. `on_event` runs on this (the UI) thread.
pub fn hook(on_event: fn()) {
    ON_EVENT.with(|c| c.set(Some(on_event)));
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE), // create, destroy, show, hide
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED), // Store apps hide this way
    ];
    HOOKS.with(|h| {
        let mut h = h.borrow_mut();
        for (min, max) in ranges {
            let hook = unsafe {
                SetWinEventHook(
                    min,
                    max,
                    None,
                    Some(callback),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.0.is_null() {
                h.push(hook);
            }
        }
    });
}

pub fn unhook() {
    HOOKS.with(|h| {
        for hook in h.borrow_mut().drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    });
}
