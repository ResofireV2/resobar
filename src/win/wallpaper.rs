//! Reading the desktop wallpaper so the bar can match its colors.

use std::path::PathBuf;
use std::time::SystemTime;

use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

/// The current wallpaper image file. Windows also keeps a copy of it in
/// "TranscodedWallpaper", which covers slideshows and Spotlight.
pub fn path() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let set = ok.is_ok().then(|| {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        PathBuf::from(String::from_utf16_lossy(&buf[..n]))
    });
    if let Some(p) = set.filter(|p| p.is_file()) {
        return Some(p);
    }
    let transcoded = PathBuf::from(std::env::var_os("APPDATA")?)
        .join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
    transcoded.is_file().then_some(transcoded)
}

/// Something that changes whenever the wallpaper does (path + modified time).
pub fn stamp() -> Option<(PathBuf, SystemTime)> {
    let p = path()?;
    let t = std::fs::metadata(&p).ok()?.modified().ok()?;
    Some((p, t))
}

/// Small RGB thumbnail of the wallpaper. Slow-ish: call from a worker thread.
pub fn thumbnail() -> Option<Vec<u8>> {
    let p = path()?;
    let img = image::ImageReader::open(&p)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    Some(img.thumbnail(96, 54).to_rgb8().into_raw())
}
