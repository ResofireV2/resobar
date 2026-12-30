//! Is the PC online? (Network List Manager)

use windows::Win32::Networking::NetworkListManager::{
    INetworkListManager, NetworkListManager, NLM_CONNECTIVITY_DISCONNECTED,
    NLM_CONNECTIVITY_IPV4_INTERNET, NLM_CONNECTIVITY_IPV6_INTERNET,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

/// 2 = online, 1 = connected to a network but no internet, 0 = disconnected.
pub fn state() -> i32 {
    unsafe {
        let Ok(nlm) =
            CoCreateInstance::<_, INetworkListManager>(&NetworkListManager, None, CLSCTX_ALL)
        else {
            return 2; // can't tell; don't show a scary icon
        };
        let Ok(c) = nlm.GetConnectivity() else {
            return 2;
        };
        if c.0 & (NLM_CONNECTIVITY_IPV4_INTERNET.0 | NLM_CONNECTIVITY_IPV6_INTERNET.0) != 0 {
            2
        } else if c != NLM_CONNECTIVITY_DISCONNECTED {
            1
        } else {
            0
        }
    }
}

/// Calls `on_change` (on the UI thread) whenever Windows says connectivity
/// changed. False if Windows can't (older versions): check on a timer then.
pub fn watch(on_change: fn()) -> bool {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HANDLE, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::NotifyNetworkConnectivityHintChange;
    use windows::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT;

    static ON_CHANGE: OnceLock<fn()> = OnceLock::new();
    let _ = ON_CHANGE.set(on_change);

    unsafe extern "system" fn hint(
        _ctx: *const core::ffi::c_void,
        _h: NL_NETWORK_CONNECTIVITY_HINT,
    ) {
        if let Some(f) = ON_CHANGE.get().copied() {
            // Once now, and again shortly: the "internet" part of the state
            // can take a moment to catch up after a change.
            let _ = slint::invoke_from_event_loop(move || {
                f();
                slint::Timer::single_shot(std::time::Duration::from_secs(3), f);
            });
        }
    }

    let mut handle = HANDLE::default();
    let rc = unsafe { NotifyNetworkConnectivityHintChange(Some(hint), None, false, &mut handle) };
    // The registration lasts as long as Resobar runs.
    rc == NO_ERROR
}
