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
    EDataFlow, ERole, IMMNotificationClient, IMMNotificationClient_Impl,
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
    });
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
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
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
            let ep = w
                .devices
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .and_then(|d| d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None));
            if let Ok(ep) = ep {
                let sink: IAudioEndpointVolumeCallback = VolumeSink.into();
                if ep.RegisterControlChangeNotify(&sink).is_ok() {
                    w.endpoint = Some((ep, sink));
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
                let _ = w
                    .devices
                    .UnregisterEndpointNotificationCallback(&w.devices_sink);
            }
        }
    });
}
