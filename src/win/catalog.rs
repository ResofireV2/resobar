//! Every installed app: the same list Windows shows under "All apps".
//!
//! Read from the Shell's AppsFolder, which covers regular programs (from the
//! Start menu shortcut folders) and Store apps alike. Each entry is launched by
//! its AppUserModelID via "shell:AppsFolder\<id>".

use windows::core::Interface;
use windows::core::PCWSTR;
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_Link_TargetParsingPath};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
    SHGetKnownFolderItem, KF_FLAG_DEFAULT, SIGDN_NORMALDISPLAY,
};

use super::icons::{self, IconPixels};

/// The biggest an app icon is drawn (All apps), in logical pixels. Icons are
/// kept at this size for the screen's scaling and no bigger, since every app's
/// icon stays in memory (48 px is about 9 KB each).
const ICON_LOGICAL: u32 = 48;

pub struct AppEntry {
    pub name: String,
    pub aumid: String,
    /// "shell:AppsFolder\<aumid>"
    pub launch: String,
    /// Lower-cased .exe path for regular programs (used to match windows / pins).
    pub exe: Option<String>,
    pub icon: Option<IconPixels>,
}

/// Lists all apps, with icons. Slow-ish (a second or two), so run it on a
/// worker thread; this function sets up COM for the calling thread.
pub fn load() -> Vec<AppEntry> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }.max(96);
    let icon_px = (ICON_LOGICAL * dpi).div_ceil(96);
    let mut apps = enumerate().unwrap_or_default();
    for app in apps.iter_mut() {
        app.icon = icons::icon_for_file(&app.launch).map(|px| px.scaled_to(icon_px));
    }
    unsafe { CoUninitialize() };
    apps
}

fn enumerate() -> Option<Vec<AppEntry>> {
    unsafe {
        let folder: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None).ok()?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems).ok()?;
        let mut out = Vec::new();
        loop {
            let mut batch: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = batch[0].take() else { break };
            let Ok(item) = item.cast::<IShellItem2>() else {
                continue;
            };
            let Ok(name) = item.GetDisplayName(SIGDN_NORMALDISPLAY) else {
                continue;
            };
            let name = take_string(name.0);
            let Ok(id) = item.GetString(&PKEY_AppUserModel_ID) else {
                continue;
            };
            let aumid = take_string(id.0);
            if name.is_empty() || aumid.is_empty() || is_clutter(&name) {
                continue;
            }
            let exe = item
                .GetString(&PKEY_Link_TargetParsingPath)
                .ok()
                .map(|s| take_string(s.0))
                .filter(|t| t.to_lowercase().ends_with(".exe"))
                .map(|t| t.to_lowercase());
            out.push(AppEntry {
                launch: format!(r"shell:AppsFolder\{aumid}"),
                name,
                aumid,
                exe,
                icon: None,
            });
        }
        out.sort_by_key(|a| a.name.to_lowercase());
        out.dedup_by(|a, b| a.aumid.eq_ignore_ascii_case(&b.aumid));
        Some(out)
    }
}

/// Uninstallers and help files that clutter the list.
fn is_clutter(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with("uninstall")
        || n.contains(" uninstall")
        || n.ends_with(" readme")
        || n == "readme"
}

unsafe fn take_string(p: *mut u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = PCWSTR(p).to_string().unwrap_or_default();
    CoTaskMemFree(Some(p as *const _));
    s
}
