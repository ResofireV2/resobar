//! Hosting the system tray.
//!
//! Apps add tray icons with `Shell_NotifyIcon`, which sends a WM_COPYDATA
//! message to the first window of class "Shell_TrayWnd" it finds. We create
//! our own window of that class and keep it above Explorer's (hidden) one, so
//! those messages reach us first. Every message is also passed on to
//! Explorer's tray, so Windows never loses track of any icon: when Resobar
//! exits (or crashes) the Windows tray simply carries on.
//!
//! The same window also receives the app-bar messages every docked toolbar
//! sends (including our own bar's); those are handed straight to Explorer.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW,
    GetCursorPos, GetWindowThreadProcessId, IsWindow, PostMessageW, RegisterClassExW,
    RegisterWindowMessageW, SendMessageTimeoutW, SendNotifyMessageW, SetWindowPos, HICON,
    HWND_BROADCAST, HWND_NOTOPMOST, HWND_TOPMOST, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, WM_COPYDATA, WNDCLASSEXW, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::traydata::{self, TrayMessage, NIF_ICON, NIF_MESSAGE, NIF_STATE, NIF_TIP, NIS_HIDDEN};

const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_CONTEXTMENU: u32 = 0x007B;
const NIN_SELECT: u32 = 0x0400;

/// One icon in the tray.
pub struct TrayIcon {
    pub owner: u32,
    pub id: u32,
    pub guid: Option<[u8; 16]>,
    pub callback: u32,
    pub version: u32,
    pub tip: String,
    pub hidden: bool,
    pub image: Option<Image>,
    /// Lower-cased .exe of the app that owns the icon.
    pub exe: String,
}

impl TrayIcon {
    fn is_windows_own(&self) -> bool {
        self.exe.ends_with("\\explorer.exe") || self.exe == "explorer.exe"
    }

    fn matches(&self, m: &TrayMessage) -> bool {
        match (&self.guid, &m.guid) {
            (Some(a), Some(b)) => a == b,
            _ => self.owner == m.hwnd && self.id == m.id,
        }
    }
}

thread_local! {
    static ICONS: RefCell<Vec<TrayIcon>> = const { RefCell::new(Vec::new()) };
}

static OUR_TRAY: AtomicIsize = AtomicIsize::new(0);
static ON_CHANGE: OnceLock<fn()> = OnceLock::new();

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

fn taskbar_created() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// Explorer's own tray window (not ours).
fn explorer_tray() -> Option<HWND> {
    let ours = OUR_TRAY.load(Ordering::SeqCst);
    let mut after: Option<HWND> = None;
    unsafe {
        loop {
            let h = FindWindowExW(None, after, w!("Shell_TrayWnd"), None).ok()?;
            if h.0 as isize != ours {
                return Some(h);
            }
            after = Some(h);
        }
    }
}

/// Starts hosting the tray. `on_change` runs (on the UI thread, inside the
/// message loop) whenever icons are added, changed or removed.
pub fn start(on_change: fn()) -> bool {
    let _ = ON_CHANGE.set(on_change);
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return false;
        };
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_proc),
            hInstance: module.into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let notify_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(child_proc),
            hInstance: module.into(),
            lpszClassName: w!("TrayNotifyWnd"),
            ..Default::default()
        };
        RegisterClassExW(&notify_class);

        let Ok(tray) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("Shell_TrayWnd"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        ) else {
            return false;
        };
        OUR_TRAY.store(tray.0 as isize, Ordering::SeqCst);
        // Some apps look for this child to work out where their icon is.
        let _ = CreateWindowExW(
            Default::default(),
            w!("TrayNotifyWnd"),
            None,
            WS_CHILD,
            0,
            0,
            0,
            0,
            Some(tray),
            None,
            Some(module.into()),
            None,
        );
        keep_on_top();
        // Ask every app to (re-)add its tray icons; they'll now reach us.
        let _ = SendNotifyMessageW(HWND_BROADCAST, taskbar_created(), WPARAM(0), LPARAM(0));
    }
    true
}

/// Stops hosting. Explorer already knows every icon (we forwarded them all);
/// apps are asked to re-add theirs anyway, to be safe.
pub fn stop() {
    let ours = OUR_TRAY.swap(0, Ordering::SeqCst);
    if ours != 0 {
        unsafe {
            let _ = DestroyWindow(hwnd(ours));
        }
    }
    ICONS.with(|i| i.borrow_mut().clear());
}

/// Explorer may push its tray window back in front of ours; this undoes that.
/// True while Resobar's own tray window is up (apps' icons come to it).
pub fn hosting() -> bool {
    OUR_TRAY.load(Ordering::SeqCst) != 0
}

pub fn keep_on_top() {
    let ours = OUR_TRAY.load(Ordering::SeqCst);
    if ours != 0 {
        unsafe {
            // Apps send their icons to the first tray window they find. Keep
            // Windows' hidden one out of the always-on-top group so ours,
            // which is in it, always comes first.
            if let Some(theirs) = explorer_tray() {
                let _ = SetWindowPos(
                    theirs,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let _ = SetWindowPos(
                hwnd(ours),
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Drops icons whose app has gone away without removing them.
pub fn prune() {
    let removed = ICONS.with(|icons| {
        let mut icons = icons.borrow_mut();
        let before = icons.len();
        icons.retain(|i| unsafe { IsWindow(Some(hwnd(i.owner as isize))).as_bool() });
        before != icons.len()
    });
    if removed {
        changed();
    }
}

/// Visible icons, in the order they were added: (key, tip, image, exe).
/// Icons from running apps. Windows' own icons (volume, network, power,
/// eject...) come from Explorer and are left out: the bar has its own.
pub fn visible() -> Vec<(usize, String, Option<Image>, String)> {
    ICONS.with(|icons| {
        icons
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, i)| !i.hidden && !i.is_windows_own())
            .map(|(n, i)| (n, i.tip.clone(), i.image.clone(), i.exe.clone()))
            .collect()
    })
}

/// Windows' "Safely Remove Hardware and Eject Media" icon, while it's showing.
pub fn eject_index() -> Option<usize> {
    ICONS.with(|icons| {
        icons
            .borrow()
            .iter()
            .position(|i| !i.hidden && i.is_windows_own() && is_eject_tip(&i.tip))
    })
}

fn is_eject_tip(tip: &str) -> bool {
    let t = tip.to_lowercase();
    t.contains("safely remove") || t.contains("eject")
}

/// Every icon we hold, for the diagnostics file.
pub fn report() -> String {
    ICONS.with(|icons| {
        let mut out = String::new();
        out += "recent activity:\n";
        out += &REPORT_LOG.with(|r| r.borrow().clone());
        out += "\n\nicons:\n";
        for i in icons.borrow().iter() {
            let guid = i
                .guid
                .map(|g| g.iter().map(|b| format!("{b:02x}")).collect::<String>())
                .unwrap_or_else(|| "-".into());
            out += &format!(
                "{}\n    exe:     {}\n    guid:    {}\n    hidden:  {}  windows: {}\n",
                if i.tip.is_empty() {
                    "(no tooltip)"
                } else {
                    &i.tip
                },
                i.exe,
                guid,
                i.hidden,
                i.is_windows_own()
            );
        }
        out
    })
}

pub enum Click {
    Left,
    Double,
    Right,
}

/// Sends a click to the app that owns icon `index` (as returned by `visible`).
pub fn click(index: usize, kind: Click) {
    let target = ICONS.with(|icons| {
        icons
            .borrow()
            .get(index)
            .map(|i| (i.owner, i.id, i.callback, i.version))
    });
    let Some((owner, id, callback, version)) = target else {
        return;
    };
    if callback == 0 {
        return;
    }
    let mut pt = Default::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
        // Let the app bring its own window or menu to the front.
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd(owner as isize), Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
    let send = |msg: u32| {
        let (wp, lp) = traydata::callback_params(version, id, msg, pt.x, pt.y);
        unsafe {
            let _ = PostMessageW(Some(hwnd(owner as isize)), callback, WPARAM(wp), LPARAM(lp));
        }
    };
    match kind {
        Click::Left => {
            send(WM_LBUTTONDOWN);
            send(WM_LBUTTONUP);
            if version >= 4 {
                send(NIN_SELECT);
            }
        }
        Click::Double => {
            send(WM_LBUTTONDBLCLK);
            send(WM_LBUTTONUP);
        }
        Click::Right => {
            send(WM_RBUTTONDOWN);
            send(WM_RBUTTONUP);
            if version >= 3 {
                send(WM_CONTEXTMENU);
            }
        }
    }
}

fn changed() {
    if let Some(f) = ON_CHANGE.get().copied() {
        // Update the UI after this message is handled, not in the middle of it.
        let _ = slint::invoke_from_event_loop(f);
    }
}

fn icon_image(h: u32) -> Option<Image> {
    if h == 0 {
        return None;
    }
    // Icon handles are shared between processes, so we can read the app's icon directly.
    let px = unsafe { super::icons::pixels_of(HICON(h as isize as *mut _)) }?;
    Some(Image::from_rgba8(
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&px.rgba, px.width, px.height),
    ))
}

/// Recent tray activity, for the diagnostics file.
fn log(line: String) {
    thread_local! {
        static LOG: RefCell<std::collections::VecDeque<String>> = const { RefCell::new(std::collections::VecDeque::new()) };
    }
    if line.is_empty() {
        return;
    }
    LOG.with(|l| {
        let mut l = l.borrow_mut();
        if l.len() >= 60 {
            l.pop_front();
        }
        l.push_back(format!(
            "{} {line}",
            chrono::Local::now().format("%H:%M:%S%.3f")
        ));
    });
    REPORT_LOG.with(|r| {
        *r.borrow_mut() = LOG.with(|l| l.borrow().iter().cloned().collect::<Vec<_>>().join("\n"))
    });
}

thread_local! {
    static REPORT_LOG: RefCell<String> = const { RefCell::new(String::new()) };
}

fn apply(m: &TrayMessage) -> bool {
    let what = match m.message {
        traydata::NIM_ADD => "add",
        traydata::NIM_MODIFY => "change",
        traydata::NIM_DELETE => "remove",
        _ => "",
    };
    if !what.is_empty() {
        let exe = super::apps::exe_of_window(hwnd(m.hwnd as isize)).unwrap_or_default();
        let exe = exe.rsplit('\\').next().unwrap_or("").to_string();
        let known = ICONS.with(|i| i.borrow().iter().any(|i| i.matches(m)));
        // Changes are frequent (tooltips, animated icons); log only the
        // first sighting, adds and removes.
        if m.message != traydata::NIM_MODIFY || !known {
            log(format!("{what} {exe} (id {})", m.id));
        }
    }
    ICONS.with(|icons| {
        let mut icons = icons.borrow_mut();
        let pos = icons.iter().position(|i| i.matches(m));
        match m.message {
            traydata::NIM_ADD | traydata::NIM_MODIFY => {
                let idx = match (pos, m.message) {
                    (Some(p), _) => p,
                    (None, traydata::NIM_ADD) => {
                        let exe =
                            super::apps::exe_of_window(hwnd(m.hwnd as isize)).unwrap_or_default();
                        icons.push(TrayIcon {
                            owner: m.hwnd,
                            id: m.id,
                            guid: m.guid,
                            callback: 0,
                            version: 0,
                            tip: String::new(),
                            hidden: false,
                            image: None,
                            exe,
                        });
                        icons.len() - 1
                    }
                    _ => return false, // modifying an icon we never saw
                };
                let icon = &mut icons[idx];
                if m.flags & NIF_MESSAGE != 0 {
                    icon.callback = m.callback;
                }
                if m.flags & NIF_ICON != 0 {
                    icon.image = icon_image(m.icon);
                }
                if m.flags & NIF_TIP != 0 {
                    icon.tip = m.tip.clone();
                }
                if m.flags & NIF_STATE != 0 && m.state_mask & NIS_HIDDEN != 0 {
                    icon.hidden = m.state & NIS_HIDDEN != 0;
                }
                true
            }
            traydata::NIM_DELETE => match pos {
                Some(p) => {
                    icons.remove(p);
                    true
                }
                None => false,
            },
            traydata::NIM_SETVERSION => {
                if let Some(p) = pos {
                    icons[p].version = m.version;
                }
                pos.is_some()
            }
            _ => pos.is_some(),
        }
    })
}

/// Hands a message on to Explorer's tray and returns its answer.
unsafe fn forward(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let explorer = explorer_tray()?;
    let mut result = 0usize;
    let ok = SendMessageTimeoutW(
        explorer,
        msg,
        wparam,
        lparam,
        SMTO_ABORTIFHUNG,
        2000,
        Some(&mut result),
    );
    (ok.0 != 0).then_some(LRESULT(result as isize))
}

unsafe extern "system" fn tray_proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA && lparam.0 != 0 {
        let cds = &*(lparam.0 as *const COPYDATASTRUCT);
        if cds.dwData == 1 && !cds.lpData.is_null() {
            // A tray icon message: keep our copy, and Explorer's.
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let handled = traydata::parse(bytes).map(|m| apply(&m)).unwrap_or(false);
            let _ = forward(msg, wparam, lparam);
            if handled {
                changed();
            }
            return LRESULT(1);
        }
        // App-bar and other shell messages: Explorer answers those.
        return forward(msg, wparam, lparam).unwrap_or(LRESULT(0));
    }
    DefWindowProcW(h, msg, wparam, lparam)
}

unsafe extern "system" fn child_proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    DefWindowProcW(h, msg, wparam, lparam)
}

/// Asks every app to re-add its tray icons (to whichever tray is current).
pub fn broadcast_taskbar_created() {
    log("asked all apps to re-send their icons".into());
    unsafe {
        let _ = SendNotifyMessageW(HWND_BROADCAST, taskbar_created(), WPARAM(0), LPARAM(0));
    }
}

/// The process that owns an icon (its menus and windows belong to it too).
pub fn owner_pid(index: usize) -> Option<u32> {
    let owner = ICONS.with(|icons| icons.borrow().get(index).map(|i| i.owner))?;
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd(owner as isize), Some(&mut pid));
    }
    (pid != 0).then_some(pid)
}
