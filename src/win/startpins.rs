//! The apps pinned to the Windows Start menu, in order.
//!
//! Windows 11 keeps Start pins in an undocumented binary file, but its own
//! `Export-StartLayout` PowerShell command writes them out as JSON:
//!
//! ```json
//! { "pinnedList": [
//!     { "desktopAppLink": "%APPDATA%\\...\\File Explorer.lnk" },
//!     { "packagedAppId": "Microsoft.WindowsStore_8wekyb3d8bbwe!App" },
//!     { "desktopAppId": "Chrome" } ] }
//! ```
//!
//! We run it hidden, read the file and delete it. Takes about a second, so
//! call this from a worker thread.

use std::os::windows::process::CommandExt;

use serde::Deserialize;

/// One Start pin, before matching it to the installed-app list.
#[derive(Debug, Clone)]
pub enum StartPin {
    /// An app ID: "shell:AppsFolder\<id>" launches it.
    AppId(String),
    /// A shortcut: its name (file name) and the .exe it points to.
    Shortcut { name: String, exe: Option<String> },
}

#[derive(Deserialize)]
struct Layout {
    #[serde(rename = "pinnedList", default)]
    pinned: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "packagedAppId")]
    packaged: Option<String>,
    #[serde(rename = "desktopAppId")]
    desktop: Option<String>,
    #[serde(rename = "desktopAppLink")]
    link: Option<String>,
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Start pins, or None if the export didn't work (so callers can fall back).
pub fn read() -> Option<Vec<StartPin>> {
    let file = std::env::temp_dir().join(format!("resobar-start-{}.json", std::process::id()));
    let status = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
        ])
        .arg(format!("Export-StartLayout -Path '{}'", file.display()))
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .ok()?;
    let text = std::fs::read_to_string(&file).ok();
    let _ = std::fs::remove_file(&file);
    if !status.success() {
        return None;
    }
    // The file may start with a byte-order mark.
    let text = text?;
    let layout: Layout = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    Some(
        layout
            .pinned
            .into_iter()
            .filter_map(|e| {
                if let Some(id) = e.packaged.or(e.desktop) {
                    return Some(StartPin::AppId(id));
                }
                let link = expand_env(&e.link?);
                let name = std::path::Path::new(&link)
                    .file_stem()?
                    .to_string_lossy()
                    .to_string();
                let exe = super::pins::resolve_shortcut(&link);
                Some(StartPin::Shortcut { name, exe })
            })
            .collect(),
    )
}

/// Replaces %NAME% with the environment variable's value.
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}
