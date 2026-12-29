//! Live window thumbnails: Windows draws a live picture of another window
//! into part of one of ours (the same feature its taskbar previews use).
//! Nothing is copied or captured by Resobar, so it costs us nothing.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
    DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

/// A live thumbnail of `source`, shown in window `dest`.
pub struct Thumb(isize);

impl Thumb {
    /// None for a minimized window (Windows has no picture of it) or on failure.
    pub fn new(dest: isize, source: isize) -> Option<Thumb> {
        unsafe {
            if IsIconic(hwnd(source)).as_bool() {
                return None;
            }
            DwmRegisterThumbnail(hwnd(dest), hwnd(source))
                .ok()
                .map(Thumb)
        }
    }

    /// Shows it inside `area` (physical pixels, relative to the destination
    /// window), as large as fits while keeping the window's proportions.
    pub fn place(&self, area: RECT) {
        unsafe {
            let Ok(size) = DwmQueryThumbnailSourceSize(self.0) else {
                return;
            };
            let (aw, ah) = (
                (area.right - area.left) as f32,
                (area.bottom - area.top) as f32,
            );
            let (sw, sh) = (size.cx.max(1) as f32, size.cy.max(1) as f32);
            let k = (aw / sw).min(ah / sh);
            let (w, h) = ((sw * k).round() as i32, (sh * k).round() as i32);
            let x = area.left + (area.right - area.left - w) / 2;
            let y = area.top + (area.bottom - area.top - h) / 2;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            let _ = DwmUpdateThumbnailProperties(self.0, &props);
        }
    }
}

impl Drop for Thumb {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.0);
        }
    }
}
