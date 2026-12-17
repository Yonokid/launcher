#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// Off Windows only part of the shared modules is used: the rest serves the interface.
#![cfg_attr(not(windows), allow(dead_code, unused_imports))]

pub const APP_VERSION: &str = "1.0.0.3";

// Compiles the texts of locales/*.yml into the binary. A key missing from a locale is
// shown in English; i18n::tests checks that no locale misses any.
rust_i18n::i18n!("locales", fallback = "en");

mod db;
mod detect;
mod i18n;
mod ini;
mod server;
mod storage;

#[cfg(windows)]
mod awl;
#[cfg(windows)]
mod cards;
#[cfg(windows)]
mod file_util;
#[cfg(windows)]
mod filedialog;
#[cfg(windows)]
mod font_file;
#[cfg(windows)]
mod games;
#[cfg(windows)]
mod icf;
#[cfg(windows)]
mod loaders;
#[cfg(windows)]
mod netinfo;
#[cfg(windows)]
mod rawinput;
#[cfg(windows)]
mod reactor_app;
#[cfg(windows)]
mod room_sync;
#[cfg(windows)]
mod roomdir;
#[cfg(windows)]
mod update;
#[cfg(windows)]
mod vpn;
#[cfg(windows)]
mod win_main;
#[cfg(windows)]
mod win_util;

/// Off Windows only the `initialD.ini` rewrite of the games is needed.
#[cfg(not(windows))]
mod games {
    pub mod initiald;
    #[cfg(test)]
    pub(crate) mod test_input;
}
#[cfg(not(windows))]
mod linux;

fn main() {
    #[cfg(windows)]
    win_main::main();
    #[cfg(not(windows))]
    linux::main();
}
