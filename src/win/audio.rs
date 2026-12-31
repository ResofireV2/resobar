//! Speaker volume and mute for the default output device (Core Audio).

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

fn endpoint() -> Option<IAudioEndpointVolume> {
    if let Some(ep) = WATCH.with(|w| {
        w.borrow()
            .as_ref()
            .and_then(|w| w.endpoint.as_ref().map(|(ep, _)| ep.clone()))
    }) {
        return Some(ep);
    }
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let speakers = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        speakers
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .ok()
    }
}

/// (volume 0..1, muted), or None if there's no output device.
pub fn get() -> Option<(f32, bool)> {
    let ep = endpoint()?;
    unsafe {
        let v = ep.GetMasterVolumeLevelScalar().ok()?;
        let m = ep.GetMute().ok()?.as_bool();
        Some((v, m))
    }
}

pub fn set_volume(v: f32) {
    if let Some(ep) = endpoint() {
        unsafe {
            let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
            // Turning the volume up unmutes, like Windows does.
            if v > 0.0 {
                let _ = ep.SetMute(false, std::ptr::null());
            }
        }
    }
}

pub fn set_mute(m: bool) {
    if let Some(ep) = endpoint() {
        unsafe {
            let _ = ep.SetMute(m, std::ptr::null());
        }
    }
}

// ---------------------------------------------------------------------------
// Change notifications: Windows tells us when the volume or the default
// speakers change, so nothing has to keep checking.
// ---------------------------------------------------------------------------

use std::cell::RefCell;
use windows::core::{implement, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    EDataFlow, ERole, IAudioSessionControl, IAudioSessionManager2, IAudioSessionNotification,
    IAudioSessionNotification_Impl, IMMNotificationClient, IMMNotificationClient_Impl,
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE,
};

static ON_CHANGE: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

fn changed() {
    if let Some(f) = ON_CHANGE.get().copied() {
        let _ = slint::invoke_from_event_loop(f);
    }
}

fn device_changed() {
    let _ = slint::invoke_from_event_loop(|| {
        rewatch();
        if let Some(f) = ON_CHANGE.get() {
            f();
        }
        if let Some(f) = ON_LIST.get() {
            f();
        }
    });
}

/// Devices were added, removed, or apps started playing.
fn list_changed() {
    if let Some(f) = ON_LIST.get().copied() {
        let _ = slint::invoke_from_event_loop(f);
    }
}

static ON_LIST: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Calls `on_list` (on the UI thread) when output devices come and go, the
/// default changes, or an app starts a new sound session.
pub fn watch_lists(on_list: fn()) {
    let _ = ON_LIST.set(on_list);
}

#[implement(IAudioSessionNotification)]
struct SessionSink;

impl IAudioSessionNotification_Impl for SessionSink_Impl {
    fn OnSessionCreated(
        &self,
        _: windows::core::Ref<'_, IAudioSessionControl>,
    ) -> windows::core::Result<()> {
        list_changed();
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeSink;

impl IAudioEndpointVolumeCallback_Impl for VolumeSink_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        changed();
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceSink;

impl IMMNotificationClient_Impl for DeviceSink_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        list_changed();
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        list_changed();
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        list_changed();
        Ok(())
    }
    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole {
            device_changed();
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

struct Watch {
    devices: IMMDeviceEnumerator,
    devices_sink: IMMNotificationClient,
    endpoint: Option<(IAudioEndpointVolume, IAudioEndpointVolumeCallback)>,
    sessions: Option<(IAudioSessionManager2, IAudioSessionNotification)>,
}

thread_local! {
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
}

/// Calls `on_change` (on the UI thread) whenever the volume, mute or default
/// speakers change. Call from the UI thread.
pub fn watch(on_change: fn()) {
    let _ = ON_CHANGE.set(on_change);
    unsafe {
        let Ok(devices) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return;
        };
        let devices_sink: IMMNotificationClient = DeviceSink.into();
        let _ = devices.RegisterEndpointNotificationCallback(&devices_sink);
        WATCH.with(|w| {
            *w.borrow_mut() = Some(Watch {
                devices,
                devices_sink,
                endpoint: None,
                sessions: None,
            })
        });
    }
    rewatch();
}

/// (Re)attaches to the current default speakers.
fn rewatch() {
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let Some(w) = w.as_mut() else { return };
        unsafe {
            if let Some((ep, sink)) = w.endpoint.take() {
                let _ = ep.UnregisterControlChangeNotify(&sink);
            }
            if let Some((mgr, sink)) = w.sessions.take() {
                let _ = mgr.UnregisterSessionNotification(&sink);
            }
            let Ok(device) = w.devices.GetDefaultAudioEndpoint(eRender, eConsole) else {
                return;
            };
            if let Ok(ep) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                let sink: IAudioEndpointVolumeCallback = VolumeSink.into();
                if ep.RegisterControlChangeNotify(&sink).is_ok() {
                    w.endpoint = Some((ep, sink));
                }
            }
            // New sound sessions on these speakers (an app starting to play).
            if let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                // Windows only reports new sessions after one enumeration.
                let _ = mgr.GetSessionEnumerator();
                let sink: IAudioSessionNotification = SessionSink.into();
                if mgr.RegisterSessionNotification(&sink).is_ok() {
                    w.sessions = Some((mgr, sink));
                }
            }
        }
    });
}

/// Stops listening (at exit).
pub fn unwatch() {
    WATCH.with(|w| {
        if let Some(w) = w.borrow_mut().take() {
            unsafe {
                if let Some((ep, sink)) = &w.endpoint {
                    let _ = ep.UnregisterControlChangeNotify(sink);
                }
                if let Some((mgr, sink)) = &w.sessions {
                    let _ = mgr.UnregisterSessionNotification(sink);
                }
                let _ = w
                    .devices
                    .UnregisterEndpointNotificationCallback(&w.devices_sink);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Output devices: list them and switch the default
// ---------------------------------------------------------------------------

use windows::core::{Interface, GUID};
use windows::Win32::Media::Audio::{
    eCommunications, eMultimedia, AudioSessionStateExpired, IAudioSessionControl2, IMMDevice,
    ISimpleAudioVolume, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoTaskMemFree, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

/// What kind of output a device is, for its icon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Speakers,
    Headphones,
    Display,
}

pub struct Device {
    pub id: String,
    /// "Speakers", "Headphones", or the device's own name for a display.
    pub name: String,
    /// The hardware it's on, e.g. "Realtek(R) Audio".
    pub detail: String,
    pub kind: Kind,
    pub default: bool,
}

const PKEY_DEVICE_DESC: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 2,
};
const PKEY_INTERFACE_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822),
    pid: 2,
};
const PKEY_FORM_FACTOR: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    pid: 0,
};

fn prop_text(store: &IPropertyStore, key: &PROPERTYKEY) -> String {
    unsafe {
        let Ok(v) = store.GetValue(key) else {
            return String::new();
        };
        let Ok(text) = PropVariantToStringAlloc(&v) else {
            return String::new();
        };
        let s = PCWSTR(text.0).to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as *const _));
        s
    }
}

fn device_id(d: &IMMDevice) -> Option<String> {
    unsafe {
        let id = d.GetId().ok()?;
        let s = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const _));
        s
    }
}

fn enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() }
}

/// The output devices that are plugged in and enabled, default first.
pub fn devices() -> Vec<Device> {
    let Some(en) = enumerator() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    unsafe {
        let default = en
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|d| device_id(&d));
        let Ok(list) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(d) = list.Item(i) else { continue };
            let Some(id) = device_id(&d) else { continue };
            let Ok(store) = d.OpenPropertyStore(STGM_READ) else {
                continue;
            };
            let desc = prop_text(&store, &PKEY_DEVICE_DESC);
            let hw = prop_text(&store, &PKEY_INTERFACE_NAME);
            let form: u32 = prop_text(&store, &PKEY_FORM_FACTOR).parse().unwrap_or(0);
            let kind = match form {
                3 | 5 => Kind::Headphones,
                9 => Kind::Display,
                _ if desc.to_lowercase().contains("headphone")
                    || desc.to_lowercase().contains("headset") =>
                {
                    Kind::Headphones
                }
                _ => Kind::Speakers,
            };
            // Monitors and TVs are best known by their own name ("LG HDR 4K").
            let (name, detail) = if kind == Kind::Display && !hw.is_empty() {
                (hw.clone(), desc.clone())
            } else {
                (desc.clone(), hw.clone())
            };
            out.push(Device {
                default: default.as_deref() == Some(id.as_str()),
                id,
                name: if name.is_empty() {
                    "Speakers".into()
                } else {
                    name
                },
                detail,
                kind,
            });
        }
    }
    out.sort_by_key(|d| !d.default);
    out
}

/// The kind of the current default output, for the bar's icon.
pub fn default_kind() -> Kind {
    devices()
        .into_iter()
        .find(|d| d.default)
        .map(|d| d.kind)
        .unwrap_or(Kind::Speakers)
}

/// Windows' own (undocumented but long-stable) way to change the default
/// device, as the Sound settings page does. Every audio switcher uses it.
#[allow(non_snake_case, dead_code)]
mod policy {
    use windows::core::{HRESULT, PCWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::ERole;
    #[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: windows::core::IUnknown {
        fn GetMixFormat(&self, id: PCWSTR, format: *mut *mut core::ffi::c_void) -> HRESULT;
        fn GetDeviceFormat(
            &self,
            id: PCWSTR,
            default: i32,
            format: *mut *mut core::ffi::c_void,
        ) -> HRESULT;
        fn ResetDeviceFormat(&self, id: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(
            &self,
            id: PCWSTR,
            endpoint: *mut core::ffi::c_void,
            mix: *mut core::ffi::c_void,
        ) -> HRESULT;
        fn GetProcessingPeriod(
            &self,
            id: PCWSTR,
            default: i32,
            a: *mut i64,
            b: *mut i64,
        ) -> HRESULT;
        fn SetProcessingPeriod(&self, id: PCWSTR, period: *mut i64) -> HRESULT;
        fn GetShareMode(&self, id: PCWSTR, mode: *mut core::ffi::c_void) -> HRESULT;
        fn SetShareMode(&self, id: PCWSTR, mode: *mut core::ffi::c_void) -> HRESULT;
        fn GetPropertyValue(
            &self,
            id: PCWSTR,
            store: i32,
            key: *const PROPERTYKEY,
            value: *mut core::ffi::c_void,
        ) -> HRESULT;
        fn SetPropertyValue(
            &self,
            id: PCWSTR,
            store: i32,
            key: *const PROPERTYKEY,
            value: *mut core::ffi::c_void,
        ) -> HRESULT;
        fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
        fn SetEndpointVisibility(&self, id: PCWSTR, visible: i32) -> HRESULT;
    }

    pub fn set_default_endpoint(p: &IPolicyConfig, id: PCWSTR, role: ERole) -> HRESULT {
        unsafe { p.SetDefaultEndpoint(id, role) }
    }
}
use policy::IPolicyConfig;

const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Makes `id` the default output for everything (apps, games and calls).
pub fn set_default(id: &str) -> bool {
    unsafe {
        let Ok(policy) =
            CoCreateInstance::<_, IPolicyConfig>(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
        else {
            return false;
        };
        let wide = windows::core::HSTRING::from(id);
        let mut ok = true;
        for role in [eConsole, eMultimedia, eCommunications] {
            ok &= policy::set_default_endpoint(&policy, PCWSTR(wide.as_ptr()), role).is_ok();
        }
        ok
    }
}

// ---------------------------------------------------------------------------
// Per-app volume (sound sessions on the default device)
// ---------------------------------------------------------------------------

pub struct Session {
    /// Groups one app's sessions: its program, or "system" for system sounds.
    pub key: String,
    pub pid: u32,
    /// The session's own name, if it set one.
    pub label: String,
    pub system: bool,
    pub volume: f32,
    pub muted: bool,
}

thread_local! {
    /// The volume controls behind the last list, by app.
    static CONTROLS: RefCell<Vec<(String, ISimpleAudioVolume)>> = const { RefCell::new(Vec::new()) };
}

/// Apps with sound sessions on the default output, one entry per app.
pub fn sessions(own_pid: u32) -> Vec<Session> {
    let mut out: Vec<Session> = Vec::new();
    let mut controls = Vec::new();
    unsafe {
        let Some(en) = enumerator() else {
            return out;
        };
        let Ok(device) = en.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return out;
        };
        let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return out;
        };
        let Ok(list) = mgr.GetSessionEnumerator() else {
            return out;
        };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(c) = list.GetSession(i) else { continue };
            if c.GetState()
                .map(|s| s == AudioSessionStateExpired)
                .unwrap_or(true)
            {
                continue;
            }
            let Ok(c2) = c.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(vol) = c.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let pid = c2.GetProcessId().unwrap_or(0);
            if pid == own_pid && pid != 0 {
                continue;
            }
            let system = c2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK;
            let key = if system {
                "system".to_string()
            } else {
                match crate::win::apps::exe_of_pid(pid) {
                    Some(exe) => exe,
                    None => continue,
                }
            };
            let label = c
                .GetDisplayName()
                .ok()
                .map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                })
                .filter(|s| !s.is_empty() && !s.starts_with('@'))
                .unwrap_or_default();
            let volume = vol.GetMasterVolume().unwrap_or(1.0);
            let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            controls.push((key.clone(), vol));
            if out.iter().any(|s| s.key == key) {
                continue;
            }
            out.push(Session {
                key,
                pid,
                label,
                system,
                volume,
                muted,
            });
        }
    }
    CONTROLS.with(|c| *c.borrow_mut() = controls);
    // System sounds last, like Windows' mixer keeps them apart.
    out.sort_by_key(|s| s.system);
    out
}

/// Sets the volume of every session that belongs to one app.
pub fn set_session_volume(key: &str, v: f32) {
    CONTROLS.with(|c| {
        for (k, vol) in c.borrow().iter() {
            if k == key {
                unsafe {
                    let _ = vol.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
                    if v > 0.0 {
                        let _ = vol.SetMute(false, std::ptr::null());
                    }
                }
            }
        }
    });
}

pub fn set_session_mute(key: &str, m: bool) {
    CONTROLS.with(|c| {
        for (k, vol) in c.borrow().iter() {
            if k == key {
                unsafe {
                    let _ = vol.SetMute(m, std::ptr::null());
                }
            }
        }
    });
}
