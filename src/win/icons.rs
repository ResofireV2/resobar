//! Pulling an app's own icon out of its .exe at high resolution.

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    SHGetFileInfoW, SHGetImageList, SHParseDisplayName, SHFILEINFOW, SHGFI_PIDL,
    SHGFI_SYSICONINDEX, SHIL_EXTRALARGE, SHIL_JUMBO,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

/// RGBA pixels plus size.
pub struct IconPixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl IconPixels {
    /// Shrinks the image so neither side exceeds `max` (box filter, keeps
    /// transparency correct by weighting colors with alpha).
    pub fn scaled_to(self, max: u32) -> IconPixels {
        if self.width <= max && self.height <= max {
            return self;
        }
        let scale = self.width.max(self.height) as f32 / max as f32;
        let (w, h) = (
            ((self.width as f32 / scale).round() as u32).max(1),
            ((self.height as f32 / scale).round() as u32).max(1),
        );
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let (x0, x1) = (
                    (x as f32 * scale) as u32,
                    (((x + 1) as f32 * scale) as u32).min(self.width),
                );
                let (y0, y1) = (
                    (y as f32 * scale) as u32,
                    (((y + 1) as f32 * scale) as u32).min(self.height),
                );
                let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                for sy in y0..y1.max(y0 + 1) {
                    for sx in x0..x1.max(x0 + 1) {
                        let i = ((sy * self.width + sx) * 4) as usize;
                        let pa = self.rgba[i + 3] as u32;
                        r += self.rgba[i] as u32 * pa;
                        g += self.rgba[i + 1] as u32 * pa;
                        b += self.rgba[i + 2] as u32 * pa;
                        a += pa;
                        n += 1;
                    }
                }
                let o = ((y * w + x) * 4) as usize;
                if let (Some(r), Some(g), Some(b)) =
                    (r.checked_div(a), g.checked_div(a), b.checked_div(a))
                {
                    out[o] = r as u8;
                    out[o + 1] = g as u8;
                    out[o + 2] = b as u8;
                }
                out[o + 3] = (a / n.max(1)) as u8;
            }
        }
        IconPixels {
            width: w,
            height: h,
            rgba: out,
        }
    }
}

/// Best available icon for a file: 256px if the app ships one, else 48px.
pub fn icon_for_file(path: &str) -> Option<IconPixels> {
    let index = system_icon_index(path)?;
    if let Some(big) = from_image_list(SHIL_JUMBO as i32, index) {
        // Apps without a 256px icon get a tiny one centered in a 256px canvas;
        // in that case the 48px version looks much better.
        if visible_width(&big) * 2 >= big.width {
            return Some(big);
        }
    }
    from_image_list(SHIL_EXTRALARGE as i32, index)
}

fn system_icon_index(path: &str) -> Option<i32> {
    let mut info = SHFILEINFOW::default();
    let size = std::mem::size_of::<SHFILEINFOW>() as u32;
    let ok = unsafe {
        if path.to_lowercase().starts_with("shell:") {
            // Store apps and other Shell items: go through their ID list.
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(&HSTRING::from(path), None, &mut pidl, 0, None).is_err()
                || pidl.is_null()
            {
                return None;
            }
            let r = SHGetFileInfoW(
                PCWSTR(pidl as *const u16),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut info),
                size,
                SHGFI_SYSICONINDEX | SHGFI_PIDL,
            );
            CoTaskMemFree(Some(pidl as *const _));
            r
        } else {
            SHGetFileInfoW(
                &HSTRING::from(path),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut info),
                size,
                SHGFI_SYSICONINDEX,
            )
        }
    };
    (ok != 0).then_some(info.iIcon)
}

fn from_image_list(list: i32, index: i32) -> Option<IconPixels> {
    unsafe {
        let images: IImageList = SHGetImageList(list).ok()?;
        let icon = images.GetIcon(index, ILD_TRANSPARENT.0).ok()?;
        let pixels = hicon_to_rgba(icon);
        let _ = DestroyIcon(icon);
        pixels
    }
}

/// Pixels of an icon handle (which may belong to another app; the handle is
/// only read, not destroyed).
///
/// # Safety
/// `icon` must be a valid icon handle.
pub unsafe fn pixels_of(icon: HICON) -> Option<IconPixels> {
    hicon_to_rgba(icon)
}

unsafe fn hicon_to_rgba(icon: HICON) -> Option<IconPixels> {
    let mut info = ICONINFO::default();
    GetIconInfo(icon, &mut info).ok()?;
    let color = info.hbmColor;
    let mask = info.hbmMask;
    let cleanup = || {
        if !color.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(color.0));
        }
        if !mask.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(mask.0));
        }
    };
    if color.0.is_null() {
        cleanup();
        return None;
    }

    let mut bm = BITMAP::default();
    GetObjectW(
        HGDIOBJ(color.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut BITMAP as *mut _),
    );
    let (w, h) = (bm.bmWidth.max(0) as u32, bm.bmHeight.max(0) as u32);
    if w == 0 || h == 0 {
        cleanup();
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let dc = CreateCompatibleDC(None);
    let lines = GetDIBits(
        dc,
        color,
        0,
        h,
        Some(bgra.as_mut_ptr() as *mut _),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(dc);
    cleanup();
    if lines == 0 {
        return None;
    }

    // Very old icons have no alpha channel at all; treat them as opaque.
    let has_alpha = bgra.chunks_exact(4).any(|p| p[3] != 0);
    let mut rgba = Vec::with_capacity(bgra.len());
    for p in bgra.chunks_exact(4) {
        rgba.extend_from_slice(&[p[2], p[1], p[0], if has_alpha { p[3] } else { 255 }]);
    }
    Some(IconPixels {
        width: w,
        height: h,
        rgba,
    })
}

/// Width of the non-transparent part of the image.
fn visible_width(img: &IconPixels) -> u32 {
    let (mut min_x, mut max_x) = (u32::MAX, 0u32);
    for y in 0..img.height {
        for x in 0..img.width {
            if img.rgba[((y * img.width + x) * 4 + 3) as usize] > 16 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
            }
        }
    }
    if min_x == u32::MAX {
        0
    } else {
        max_x - min_x + 1
    }
}
