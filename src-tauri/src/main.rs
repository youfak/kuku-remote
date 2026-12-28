#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(code) = kuku_remote_backend::run_early_headless_cli_if_needed() {
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }
    kuku_remote_app_lib::run();
}
