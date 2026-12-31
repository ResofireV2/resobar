//! Finding open windows, and launching / switching to / closing apps.

use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetLastActivePopup, GetWindow,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, ShowWindow, GA_ROOTOWNER, GWL_EXSTYLE, GW_OWNER,
    SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL, WM_CLOSE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

/// One top-level window that would normally appear on a taskbar.
#[derive(Debug, Clone)]
pub struct AppWindow {
    pub hwnd: isize,
    /// Lower-cased full path of the owning process's .exe.
    pub exe: String,
    /// The app's AppUserModelID, if it has one. Store apps all run inside a
    /// shared host process, so this is the only way to tell them apart.
    pub aumid: Option<String>,
}

/// (process id, exe, aumid) for a window.
type Identity = (u32, String, Option<String>);

thread_local! {
    /// hwnd -> identity. Looking these up costs a few system calls, and the
    /// window list is refreshed several times a second.
    static CACHE: std::cell::RefCell<std::collections::HashMap<isize, Identity>> = Default::default();
}

fn process_id(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// The AppUserModelID set on a window (Store apps, and desktop apps that set one).
fn window_aumid(h: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let text = PropVariantToStringAlloc(&value).ok()?;
        let s = PCWSTR(text.0).to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as *const _));
        (!s.is_empty()).then_some(s)
    }
}

/// The AppUserModelID of a packaged (Store-installed) process.
fn process_aumid(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut len = 512u32;
        let mut buf = vec![0u16; len as usize];
        let rc = GetApplicationUserModelId(process, &mut len, Some(PWSTR(buf.as_mut_ptr())));
        let _ = CloseHandle(process);
        if rc != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]);
        (!s.is_empty()).then_some(s)
    }
}

/// Window identity, cached per window.
fn identify(h: HWND) -> Option<(String, Option<String>)> {
    let pid = process_id(h);
    if pid == 0 {
        return None;
    }
    let key = h.0 as isize;
    if let Some((cached_pid, exe, aumid)) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        if cached_pid == pid {
            return Some((exe, aumid));
        }
    }
    let exe = exe_of_window(h)?;
    let aumid = window_aumid(h).or_else(|| process_aumid(pid));
    CACHE.with(|c| {
        c.borrow_mut()
            .insert(key, (pid, exe.clone(), aumid.clone()))
    });
    Some((exe, aumid))
}

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Same rules Explorer uses (approximately) for "does this window get a button".
fn is_taskbar_window(h: HWND, own: HWND) -> bool {
    unsafe {
        if h == own || !IsWindowVisible(h).as_bool() {
            return false;
        }
        // Never list Resobar's own windows (bar, popups, tray host).
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == windows::Win32::System::Threading::GetCurrentProcessId() {
            return false;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app_window = ex & WS_EX_APPWINDOW.0 != 0;
        if !app_window {
            if ex & WS_EX_TOOLWINDOW.0 != 0 || ex & WS_EX_NOACTIVATE.0 != 0 {
                return false;
            }
            if GetWindow(h, GW_OWNER)
                .map(|o| !o.0.is_null())
                .unwrap_or(false)
            {
                return false;
            }
        }
        // Hidden UWP windows and windows on other virtual desktops are "cloaked".
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }
        if GetWindowTextLengthW(h) == 0 {
            return false;
        }
        !matches!(
            class_name(h).as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        )
    }
}

pub fn exe_of_window(h: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    exe_of_pid(pid)
}

/// A process's program, lower case, and its Store app id if it has one.
pub fn app_of_pid(pid: u32) -> Option<(String, Option<String>)> {
    Some((exe_of_pid(pid)?, process_aumid(pid)))
}

/// What a program calls itself (its file description), e.g. "Hollow Knight".
pub fn file_description(exe: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    unsafe {
        let path = HSTRING::from(exe);
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut _).ok()?;
        // The first language and code page the file lists.
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(
            data.as_ptr() as *const _,
            windows::core::w!("\\VarFileInfo\\Translation"),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            || len < 4
        {
            return None;
        }
        let lang = *(ptr as *const u16);
        let cp = *(ptr as *const u16).add(1);
        let key = HSTRING::from(format!(
            "\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"
        ));
        if !VerQueryValueW(data.as_ptr() as *const _, &key, &mut ptr, &mut len).as_bool()
            || len == 0
        {
            return None;
        }
        let text = PCWSTR(ptr as *const u16).to_string().ok()?;
        let text = text.trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

pub fn exe_of_pid(pid: u32) -> Option<String> {
    unsafe {
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]).to_lowercase())
    }
}

struct EnumState {
    own: HWND,
    out: Vec<AppWindow>,
}

unsafe extern "system" fn enum_proc(h: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut EnumState);
    if is_taskbar_window(h, state.own) {
        if let Some((exe, aumid)) = identify(h) {
            state.out.push(AppWindow {
                hwnd: h.0 as isize,
                exe,
                aumid,
            });
        }
    }
    BOOL(1)
}

/// True if `h` was on the bar at the last refresh.
pub fn listed(h: isize) -> bool {
    CACHE.with(|c| c.borrow().contains_key(&h))
}

/// True if `h` would get a button now (visible, titled, not a tool or owned
/// pop-up window).
pub fn could_list(h: HWND) -> bool {
    is_taskbar_window(h, HWND::default())
}

/// All windows that should have a taskbar button, in Z-order (most recent first).
pub fn list_windows(own: isize) -> Vec<AppWindow> {
    let mut state = EnumState {
        own: hwnd(own),
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut state as *mut EnumState as isize),
        );
    }
    // Forget windows that have closed.
    let live: std::collections::HashSet<isize> = state.out.iter().map(|w| w.hwnd).collect();
    CACHE.with(|c| c.borrow_mut().retain(|k, _| live.contains(k)));
    state.out
}

/// The window the user is currently working in (its top-level owner).
pub fn foreground() -> isize {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return 0;
        }
        let root = GetAncestor(fg, GA_ROOTOWNER);
        if root.0.is_null() {
            fg.0 as isize
        } else {
            root.0 as isize
        }
    }
}

pub fn is_minimized(h: isize) -> bool {
    unsafe { IsIconic(hwnd(h)).as_bool() }
}

pub fn activate(h: isize) {
    unsafe {
        let w = hwnd(h);
        if IsIconic(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
        }
        // Bring any modal dialog the window owns to the front instead.
        let target = GetLastActivePopup(w);
        let target = if target.0.is_null() { w } else { target };
        let _ = SetForegroundWindow(target);
    }
}

pub fn minimize(h: isize) {
    unsafe {
        let _ = ShowWindow(hwnd(h), SW_MINIMIZE);
    }
}

pub fn close(h: isize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd(h)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Runs a program, shortcut, or shell: URI.
pub fn launch(target: &str, args: Option<&str>) {
    let file = HSTRING::from(target);
    let params = args.map(HSTRING::from);
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR::null(),
            &file,
            params
                .as_ref()
                .map(|p| PCWSTR(p.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// The exact foreground window (not its owner).
pub fn foreground_raw() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

/// A window's title text.
pub fn window_title(h: isize) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd(h), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// True while the window still exists.
pub fn is_window(h: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd(h))).as_bool() }
}
