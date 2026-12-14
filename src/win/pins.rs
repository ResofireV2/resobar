//! First-run import of the apps pinned to the Windows taskbar.

use std::path::Path;

use windows::core::{w, Interface, HSTRING};
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

use crate::config::Pinned;

/// Reads the shortcuts Windows keeps for pinned taskbar apps.
pub fn import_windows_pins() -> Vec<Pinned> {
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return Vec::new();
    };
    let dir =
        Path::new(&appdata).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut links: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|x| x.eq_ignore_ascii_case("lnk"))
                .unwrap_or(false)
        })
        .collect();
    sort_like_windows_taskbar(&mut links);

    links
        .into_iter()
        .filter_map(|lnk| {
            let name = lnk.file_stem()?.to_string_lossy().to_string();
            let lnk_str = lnk.to_string_lossy().to_string();
            let target = resolve_shortcut(&lnk_str);
            Some(match target {
                Some(t) if t.to_lowercase().ends_with(".exe") => Pinned {
                    name,
                    path: t,
                    launch: Some(lnk_str),
                    args: None,
                    icon: None,
                    tint: None,
                },
                // Store apps and other shortcuts without an .exe target: launch the shortcut itself.
                _ => Pinned {
                    name,
                    path: lnk_str,
                    launch: None,
                    args: None,
                    icon: None,
                    tint: None,
                },
            })
        })
        .collect()
}

fn resolve_shortcut(lnk: &str) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(lnk), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]);
        (!s.is_empty()).then_some(s)
    }
}

/// Puts the shortcuts in the same left-to-right order as the Windows taskbar.
///
/// Windows keeps that order in a binary registry value ("Taskband\Favorites")
/// that mentions each pinned shortcut's file name in sequence. We sort by
/// where each name first appears in it; anything not found goes last,
/// alphabetically.
fn sort_like_windows_taskbar(links: &mut [std::path::PathBuf]) {
    let blob = taskband_favorites().unwrap_or_default();
    // The names are stored as UTF-16; decode at both byte alignments to be safe.
    let texts: Vec<String> = (0..2)
        .map(|align| {
            let units: Vec<u16> = blob
                .get(align..)
                .unwrap_or(&[])
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            String::from_utf16_lossy(&units).to_lowercase()
        })
        .collect();
    let position = |p: &std::path::PathBuf| -> usize {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        texts
            .iter()
            .filter_map(|t| t.find(&name))
            .min()
            .unwrap_or(usize::MAX)
    };
    links.sort_by(|a, b| position(a).cmp(&position(b)).then_with(|| a.cmp(b)));
}

fn taskband_favorites() -> Option<Vec<u8>> {
    unsafe {
        let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband");
        let mut size = 0u32;
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            w!("Favorites"),
            RRF_RT_REG_BINARY,
            None,
            None,
            Some(&mut size),
        )
        .ok()
        .ok()?;
        let mut buf = vec![0u8; size as usize];
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            w!("Favorites"),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
        .ok()
        .ok()?;
        buf.truncate(size as usize);
        Some(buf)
    }
}
