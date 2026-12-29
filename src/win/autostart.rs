//! Starting Resobar with Windows: a value under the current user's Run key.

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "Resobar";

fn command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\"", exe.display()))
}

fn open(access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let mut key = HKEY::default();
    let ok = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN),
            Some(0),
            access,
            &mut key,
        )
    };
    ok.is_ok().then_some(key)
}

fn current_value() -> Option<String> {
    let key = open(KEY_QUERY_VALUE)?;
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegQueryValueExW(
            key,
            &HSTRING::from(NAME),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if ok.is_err() {
        return None;
    }
    let n = (size as usize / 2).min(buf.len());
    Some(
        String::from_utf16_lossy(&buf[..n])
            .trim_end_matches('\0')
            .to_string(),
    )
}

pub fn is_on() -> bool {
    current_value().is_some()
}

pub fn set(on: bool) {
    let Some(key) = open(KEY_SET_VALUE) else {
        return;
    };
    unsafe {
        if on {
            if let Some(cmd) = command() {
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                let _ = RegSetValueExW(key, &HSTRING::from(NAME), Some(0), REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(key, PCWSTR(HSTRING::from(NAME).as_ptr()));
        }
        let _ = RegCloseKey(key);
    }
}

/// If starting with Windows is on but points at an old copy of the exe
/// (it was moved or updated elsewhere), point it at this one.
pub fn refresh_path() {
    if let (Some(now), Some(want)) = (current_value(), command()) {
        if !now.eq_ignore_ascii_case(&want) {
            set(true);
        }
    }
}
