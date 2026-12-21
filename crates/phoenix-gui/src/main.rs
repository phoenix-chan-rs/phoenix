#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! `cargo run -p phoenix-gui` — Phoenix, the native GPUI app (binary `phoenix.exe`).
//!
//! Release builds use the Windows GUI subsystem (no console window); debug builds keep console
//! output for diagnostics.

fn main() {
    let process_start = std::time::Instant::now();
    if let Err(error) = phoenix_gui::run(process_start) {
        eprintln!("[phoenix] fatal: {error}");
        std::process::exit(1);
    }
}
