//! Native right-click menus. (Custom-styled menus come with the launcher work.)

use windows::core::HSTRING;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow,
    TrackPopupMenu, MF_GRAYED, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

pub enum Entry<'a> {
    Item(u32, &'a str),
    Disabled(&'a str),
    Separator,
}

/// Shows a menu at the mouse pointer. Returns the chosen item's id, if any.
pub fn show(owner: isize, entries: &[Entry]) -> Option<u32> {
    unsafe {
        let hwnd = HWND(owner as *mut core::ffi::c_void);
        let menu = CreatePopupMenu().ok()?;
        for e in entries {
            let _ = match e {
                Entry::Item(id, label) => {
                    AppendMenuW(menu, MF_STRING, *id as usize, &HSTRING::from(*label))
                }
                Entry::Disabled(label) => {
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(*label))
                }
                Entry::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, None),
            };
        }
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Required so the menu closes when you click elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        (chosen.0 > 0).then_some(chosen.0 as u32)
    }
}
