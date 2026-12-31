// Release builds run without a console window. Debug builds (cargo run) keep
// one so you can see log output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
mod config;
mod iconify;
mod lineicons;
mod style;
mod themes;
mod tone;
mod traydata;
#[cfg(windows)]
mod win;

slint::include_modules!();

#[cfg(windows)]
fn main() {
    app::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Resobar only runs on Windows.");
}
