//! A tiny second copy of the program that waits for the bar to exit and then
//! restores the Windows taskbar. If the bar crashes, this is what saves you.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
};

pub fn run(bar_pid: u32, prev_state: u32) {
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, bar_pid) {
            WaitForSingleObject(process, INFINITE);
            let _ = CloseHandle(process);
        }
    }
    // Safe to run even after a clean exit: restoring twice changes nothing.
    super::shell::restore_windows_taskbar(prev_state);
    let _ = std::fs::remove_file(crate::config::dir().join("taskbar-state"));
    // If the bar crashed while hosting the tray, have apps re-add their tray
    // icons so they reach Windows' tray.
    super::tray::broadcast_taskbar_created();
}

/// Starts the watchdog for the current process.
pub fn spawn(prev_state: u32) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .arg("--watchdog")
            .arg(std::process::id().to_string())
            .arg(prev_state.to_string())
            .spawn();
    }
}
