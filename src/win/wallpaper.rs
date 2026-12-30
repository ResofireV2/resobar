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

/// Something that changes whenever the wallpaper does: the image's path and
/// modified time, plus the modified time of Windows' own copy of the current
/// wallpaper, which is rewritten on every change (even when the path isn't).
pub fn stamp() -> Option<(PathBuf, SystemTime, Option<SystemTime>)> {
    let p = path()?;
    let t = std::fs::metadata(&p).ok()?.modified().ok()?;
    let copy = std::env::var_os("APPDATA")
        .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Themes\TranscodedWallpaper"))
        .and_then(|c| std::fs::metadata(c).ok())
        .and_then(|m| m.modified().ok());
    Some((p, t, copy))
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

/// Calls `on_change` (on the UI thread) whenever Windows rewrites its copy of
/// the current wallpaper, which it does on every change, slideshows and
/// Spotlight included. A background thread sleeps until Windows reports a
/// change in that folder, so this costs nothing while nothing changes.
pub fn watch(on_change: fn()) {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::Storage::FileSystem::{
        FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_LAST_WRITE,
    };
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};

    let Some(dir) = std::env::var_os("APPDATA")
        .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Themes"))
        .filter(|d| d.is_dir())
    else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("resobar-wallpaper".into())
        .spawn(move || unsafe {
            let Ok(handle) = FindFirstChangeNotificationW(
                &HSTRING::from(dir.as_os_str()),
                false,
                FILE_NOTIFY_CHANGE_LAST_WRITE,
            ) else {
                return;
            };
            loop {
                if WaitForSingleObject(handle, INFINITE) != WAIT_OBJECT_0 {
                    return;
                }
                let _ = slint::invoke_from_event_loop(on_change);
                if FindNextChangeNotification(handle).is_err() {
                    return;
                }
            }
        });
}
