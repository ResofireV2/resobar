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
