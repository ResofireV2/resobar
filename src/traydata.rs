//! Decoding the messages apps send to the system tray.
//!
//! `Shell_NotifyIcon` packs its arguments into a WM_COPYDATA message
//! (dwData = 1) addressed to the "Shell_TrayWnd" window. The payload is:
//!
//! ```text
//! u32 signature, u32 message (NIM_*), then NOTIFYICONDATA in its fixed
//! 32-bit layout (window and icon handles are 32-bit values even on 64-bit
//! Windows):
//!   +0   cbSize          +4   hWnd           +8   uID
//!   +12  uFlags          +16  uCallbackMsg   +20  hIcon
//!   +24  szTip[128]      +280 dwState        +284 dwStateMask
//!   +288 szInfo[256]     +800 uVersion       +804 szInfoTitle[64]
//!   +932 dwInfoFlags     +936 guidItem[16]   +952 hBalloonIcon
//! ```
//!
//! Plain Rust, no Windows calls, so it can be tested anywhere.

pub const NIM_ADD: u32 = 0;
pub const NIM_MODIFY: u32 = 1;
pub const NIM_DELETE: u32 = 2;
#[allow(dead_code)]
pub const NIM_SETFOCUS: u32 = 3;
pub const NIM_SETVERSION: u32 = 4;

pub const NIF_MESSAGE: u32 = 0x01;
pub const NIF_ICON: u32 = 0x02;
pub const NIF_TIP: u32 = 0x04;
pub const NIF_STATE: u32 = 0x08;
pub const NIF_GUID: u32 = 0x20;

pub const NIS_HIDDEN: u32 = 0x01;

/// One decoded Shell_NotifyIcon call.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayMessage {
    pub message: u32,
    pub hwnd: u32,
    pub id: u32,
    pub flags: u32,
    pub callback: u32,
    pub icon: u32,
    pub tip: String,
    pub state: u32,
    pub state_mask: u32,
    pub version: u32,
    pub guid: Option<[u8; 16]>,
}

const BASE: usize = 8; // signature + message

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

/// A NUL-terminated UTF-16 string of at most `chars` characters.
fn wstr_at(b: &[u8], off: usize, chars: usize) -> String {
    let end = (off + chars * 2).min(b.len());
    if off >= end {
        return String::new();
    }
    let units: Vec<u16> = b[off..end]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// Decodes the WM_COPYDATA payload. Fields beyond the data an older app
/// sent are left empty.
pub fn parse(b: &[u8]) -> Option<TrayMessage> {
    let message = u32_at(b, 4)?;
    let n = BASE;
    let hwnd = u32_at(b, n + 4)?;
    let id = u32_at(b, n + 8).unwrap_or(0);
    let flags = u32_at(b, n + 12).unwrap_or(0);
    let guid = if flags & NIF_GUID != 0 {
        b.get(n + 936..n + 952).map(|g| {
            let mut out = [0u8; 16];
            out.copy_from_slice(g);
            out
        })
    } else {
        None
    };
    Some(TrayMessage {
        message,
        hwnd,
        id,
        flags,
        callback: u32_at(b, n + 16).unwrap_or(0),
        icon: u32_at(b, n + 20).unwrap_or(0),
        tip: wstr_at(b, n + 24, 128),
        state: u32_at(b, n + 280).unwrap_or(0),
        state_mask: u32_at(b, n + 284).unwrap_or(0),
        version: u32_at(b, n + 800).unwrap_or(0),
        guid,
    })
}

/// Builds the WPARAM/LPARAM an app expects for a mouse event on its icon.
/// Version 4 apps get the cursor position and the event packed together;
/// older apps get their icon ID and the event.
pub fn callback_params(version: u32, id: u32, mouse_msg: u32, x: i32, y: i32) -> (usize, isize) {
    if version >= 4 {
        let wparam = ((x as u32 & 0xFFFF) | ((y as u32 & 0xFFFF) << 16)) as usize;
        let lparam = ((mouse_msg & 0xFFFF) | ((id & 0xFFFF) << 16)) as isize;
        (wparam, lparam)
    } else {
        (id as usize, mouse_msg as isize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(message: u32, flags: u32, tip: &str) -> Vec<u8> {
        let mut b = vec![0u8; BASE + 956];
        b[0..4].copy_from_slice(&0x3475_3423u32.to_le_bytes());
        b[4..8].copy_from_slice(&message.to_le_bytes());
        let n = BASE;
        b[n..n + 4].copy_from_slice(&956u32.to_le_bytes());
        b[n + 4..n + 8].copy_from_slice(&0x0001_02A4u32.to_le_bytes());
        b[n + 8..n + 12].copy_from_slice(&7u32.to_le_bytes());
        b[n + 12..n + 16].copy_from_slice(&flags.to_le_bytes());
        b[n + 16..n + 20].copy_from_slice(&0x8001u32.to_le_bytes());
        b[n + 20..n + 24].copy_from_slice(&0x0005_00F1u32.to_le_bytes());
        for (i, u) in tip.encode_utf16().enumerate() {
            b[n + 24 + i * 2..n + 26 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        b[n + 280..n + 284].copy_from_slice(&NIS_HIDDEN.to_le_bytes());
        b[n + 284..n + 288].copy_from_slice(&NIS_HIDDEN.to_le_bytes());
        b[n + 800..n + 804].copy_from_slice(&4u32.to_le_bytes());
        b
    }

    #[test]
    fn decodes_add() {
        let m = parse(&sample(
            NIM_ADD,
            NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_STATE,
            "Steam",
        ))
        .unwrap();
        assert_eq!(m.message, NIM_ADD);
        assert_eq!(m.hwnd, 0x0001_02A4);
        assert_eq!(m.id, 7);
        assert_eq!(m.callback, 0x8001);
        assert_eq!(m.icon, 0x0005_00F1);
        assert_eq!(m.tip, "Steam");
        assert_eq!(m.state & m.state_mask & NIS_HIDDEN, NIS_HIDDEN);
        assert_eq!(m.version, 4);
        assert_eq!(m.guid, None);
    }

    #[test]
    fn short_payload_still_decodes_basics() {
        let full = sample(NIM_DELETE, 0, "");
        let m = parse(&full[..BASE + 12]).unwrap();
        assert_eq!(m.message, NIM_DELETE);
        assert_eq!(m.id, 7);
        assert_eq!(m.tip, "");
    }

    #[test]
    fn callback_packing() {
        // Version 4: x/y in wparam, event + id in lparam.
        let (w, l) = callback_params(4, 7, 0x0205, 1200, 1400);
        assert_eq!(w, 1200 | (1400 << 16));
        assert_eq!(l, 0x0205 | (7 << 16));
        // Older: id in wparam, event in lparam.
        assert_eq!(callback_params(0, 7, 0x0202, 0, 0), (7, 0x0202));
    }
}
