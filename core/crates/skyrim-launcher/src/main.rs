#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Thin Skyrim SE Desktop Launcher powered 100% by upstream
//! `https://github.com/codefather-labs/living-world-framework`.

fn main() -> eframe::Result<()> {
    living_world_launcher::run_launcher(Some("Skyrim AI Control Center"))
}
