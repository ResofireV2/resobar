//! First-run import of the apps pinned to the Windows taskbar.

use std::path::Path;

use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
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
    links.sort();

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
