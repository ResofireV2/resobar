//! Importing the apps pinned to the Windows taskbar, in their real order.
//!
//! Windows 11 keeps the authoritative list in the registry value
//! HKCU\...\Explorer\Taskband\Favorites: a binary blob holding one Shell item
//! ID list ("PIDL") per pin, left to right. Only some pins also have a .lnk in
//! the "User Pinned\TaskBar" folder, so the folder alone misses apps (Store apps
//! and many apps pinned from Start). We pull the PIDLs out of the blob and ask
//! the Shell what each one is.

use std::path::Path;

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_Link_TargetParsingPath};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IShellItem2, IShellLinkW, SHCreateItemFromIDList, SHCreateItemFromParsingName, ShellLink,
    SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
};

use crate::config::Pinned;

const EXPLORER: &str = r"C:\Windows\explorer.exe";

/// The Windows taskbar's pinned apps, left to right.
pub fn import_windows_pins() -> Vec<Pinned> {
    let blob = taskband_favorites().unwrap_or_default();
    let pidls = find_pidls(&blob);
    let from_registry: Vec<Pinned> = pidls.iter().filter_map(|p| pin_from_pidl(p)).collect();
    let (source, pins) = if from_registry.is_empty() {
        // Fallback: older layout, shortcut files only.
        ("shortcut folder", dedupe(pins_from_folder()))
    } else {
        ("registry", dedupe(from_registry))
    };
    write_import_log(&blob, pidls.len(), source, &pins);
    pins
}

/// Leaves a record in %APPDATA%\Resobar\pins-import.log so an import that
/// goes wrong can be diagnosed.
fn write_import_log(blob: &[u8], found: usize, source: &str, pins: &[Pinned]) {
    use std::fmt::Write;
    let mut log = format!(
        "Favorites: {} bytes, {} entries found. Imported {} pins from the {}.\n\n",
        blob.len(),
        found,
        pins.len(),
        source
    );
    for p in pins {
        let _ = writeln!(
            log,
            "{}\n    path:   {}\n    launch: {}",
            p.name,
            p.path,
            p.launch.as_deref().unwrap_or("-")
        );
    }
    let _ = writeln!(log, "\nRaw Favorites value:");
    for chunk in blob.chunks(32) {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let _ = writeln!(log, "{}", hex.join(" "));
    }
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(crate::config::dir().join("pins-import.log"), log);
}

fn dedupe(pins: Vec<Pinned>) -> Vec<Pinned> {
    let mut out: Vec<Pinned> = Vec::new();
    for p in pins {
        if !out.iter().any(|o| o.path.eq_ignore_ascii_case(&p.path)) {
            out.push(p);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Reading the blob
// ---------------------------------------------------------------------------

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

/// Length of a well-formed ID list starting at `at` (including its 2-byte
/// terminator), if there is one.
fn pidl_len(blob: &[u8], at: usize) -> Option<usize> {
    let mut p = at;
    let mut items = 0;
    loop {
        let cb = u16::from_le_bytes([*blob.get(p)?, *blob.get(p + 1)?]) as usize;
        if cb == 0 {
            return (items > 0).then_some(p + 2 - at);
        }
        if cb < 3 || p + cb > blob.len() || items > 32 {
            return None;
        }
        p += cb;
        items += 1;
    }
}

/// Finds each pin's ID list. Every entry is stored as a 4-byte size followed by
/// an ID list of exactly that size, with some extra bytes between entries, so
/// we look for that size-then-list pattern and step past each match.
fn find_pidls(blob: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p + 6 <= blob.len() {
        let size = u32::from_le_bytes([blob[p], blob[p + 1], blob[p + 2], blob[p + 3]]) as usize;
        if (6..=8192).contains(&size) && p + 4 + size <= blob.len() {
            if let Some(len) = pidl_len(blob, p + 4) {
                // Allow the size to count the 2-byte terminator or not.
                if len == size || len == size + 2 {
                    let size = len;
                    out.push(blob[p + 4..p + 4 + size].to_vec());
                    p += 4 + size;
                    continue;
                }
            }
        }
        p += 1;
    }
    if out.is_empty() {
        // Unknown layout: fall back to any well-formed list that starts at a
        // Shell root item (type byte 0x1F). The Shell validates each one later.
        let mut p = 0usize;
        while p + 5 <= blob.len() {
            if blob[p + 2] == 0x1F {
                if let Some(len) = pidl_len(blob, p) {
                    out.push(blob[p..p + len].to_vec());
                    p += len;
                    continue;
                }
            }
            p += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Turning a PIDL into a pin
// ---------------------------------------------------------------------------

fn pin_from_pidl(pidl: &[u8]) -> Option<Pinned> {
    unsafe {
        let item: IShellItem2 = SHCreateItemFromIDList(pidl.as_ptr() as *const ITEMIDLIST).ok()?;
        let name = take_string(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?.0);
        let parsing = take_string(item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok()?.0);
        let aumid = item
            .GetString(&PKEY_AppUserModel_ID)
            .ok()
            .map(|s| take_string(s.0));
        let target = item
            .GetString(&PKEY_Link_TargetParsingPath)
            .ok()
            .map(|s| take_string(s.0));
        if name.is_empty() {
            return None;
        }
        let name = name.trim_end_matches(".lnk").to_string();

        // A shortcut file (in User Pinned\TaskBar or the Start menu).
        if parsing.to_lowercase().ends_with(".lnk") {
            let mut p = match resolve_shortcut(&parsing).filter(|t| is_exe(t)) {
                Some(exe) => pin(name, exe, Some(parsing)),
                None if name.eq_ignore_ascii_case("File Explorer") => {
                    pin(name, EXPLORER.into(), Some(parsing))
                }
                None => pin(name, parsing.clone(), None),
            };
            // Web apps (PWAs) point at the browser's .exe; their app ID is what
            // sets them apart from the browser itself.
            p.app_id = aumid.filter(|a| !a.is_empty());
            return Some(p);
        }

        // An entry from the Start menu's app list (Store apps, and many desktop apps).
        if let Some(id) = aumid.filter(|a| !a.is_empty()) {
            let launch = format!(r"shell:AppsFolder\{id}");
            if id.eq_ignore_ascii_case("Microsoft.Windows.Explorer") {
                return Some(pin(name, EXPLORER.into(), Some(launch)));
            }
            let mut p = match target.filter(|t| is_exe(t)) {
                Some(exe) => pin(name, exe, Some(launch)),
                // Store app: no .exe of its own to match on.
                None => pin(name, launch, None),
            };
            p.app_id = Some(id);
            return Some(p);
        }

        // A plain program file.
        is_exe(&parsing).then(|| pin(name, parsing, None))
    }
}

fn pin(name: String, path: String, launch: Option<String>) -> Pinned {
    Pinned {
        name,
        path,
        launch,
        args: None,
        icon: None,
        tint: None,
        app_id: None,
    }
}

fn is_exe(p: &str) -> bool {
    p.to_lowercase().ends_with(".exe")
}

unsafe fn take_string(p: *mut u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = PCWSTR(p).to_string().unwrap_or_default();
    CoTaskMemFree(Some(p as *const _));
    s
}

/// The AppUserModelID stored in a shortcut, if it has one.
pub fn shortcut_app_id(lnk: &str) -> Option<String> {
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(lnk), None).ok()?;
        let id = take_string(item.GetString(&PKEY_AppUserModel_ID).ok()?.0);
        (!id.is_empty()).then_some(id)
    }
}

pub fn resolve_shortcut(lnk: &str) -> Option<String> {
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

// ---------------------------------------------------------------------------
// Fallback: the shortcut folder
// ---------------------------------------------------------------------------

fn pins_from_folder() -> Vec<Pinned> {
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
            let lnk = lnk.to_string_lossy().to_string();
            Some(match resolve_shortcut(&lnk).filter(|t| is_exe(t)) {
                Some(exe) => pin(name, exe, Some(lnk)),
                None if name.eq_ignore_ascii_case("File Explorer") => {
                    pin(name, EXPLORER.into(), Some(lnk))
                }
                None => pin(name, lnk, None),
            })
        })
        .collect()
}
