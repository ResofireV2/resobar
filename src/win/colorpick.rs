//! The standard Windows color picker.

use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::UI::Controls::Dialogs::{
    ChooseColorW, CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW,
};

/// Opens the picker starting at `initial` (r, g, b). Returns the chosen color.
pub fn pick(owner: isize, initial: (u8, u8, u8)) -> Option<(u8, u8, u8)> {
    static mut CUSTOM: [COLORREF; 16] = [COLORREF(0x00FF_FFFF); 16];
    let rgb = initial.0 as u32 | (initial.1 as u32) << 8 | (initial.2 as u32) << 16;
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: HWND(owner as *mut _),
        rgbResult: COLORREF(rgb),
        lpCustColors: std::ptr::addr_of_mut!(CUSTOM) as *mut COLORREF,
        Flags: CC_FULLOPEN | CC_RGBINIT | CC_ANYCOLOR,
        ..Default::default()
    };
    let chosen = unsafe { ChooseColorW(&mut cc) }.as_bool();
    chosen.then(|| {
        let v = cc.rgbResult.0;
        (
            (v & 0xFF) as u8,
            ((v >> 8) & 0xFF) as u8,
            ((v >> 16) & 0xFF) as u8,
        )
    })
}
