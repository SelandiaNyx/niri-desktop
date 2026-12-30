//! Binary entrypoint for `niridesk-studio`, the All-in-One GTK4 OS configuration and runtime hub.
//! Dispatches single-setting GIO requests, the isolated decoder or display watchdog before GTK initialization.
//! Parses CLI options via `niridesk_studio::parse_studio_cli` and launches the GTK4 application
//! via `niridesk_studio::run_studio`, mapping bad CLI arguments to exit code `2` and runtime errors to `1`.
//! Does NOT own the 11 Studio UI domains (`domains/`), styling (`style/`), or `niridesk-sys` backends.

mod greeter_decoder;

use std::env;
use std::process;

use niridesk_studio::{parse_studio_cli, run_studio};

fn main() {
    if env::args_os().skip(1).eq([niridesk_studio::desktop_settings::ARG]) {
        process::exit(niridesk_studio::desktop_settings::run());
    }
    if env::args_os()
        .skip(1)
        .eq([niridesk_sys::greeter_wallpaper::decoder::ARG])
    {
        process::exit(greeter_decoder::run());
    }
    if env::args_os()
        .skip(1)
        .eq([niridesk_sys::niri::display::GUARD_ARG])
    {
        if !niridesk_sys::niri::display::run_preview_helper() {
            process::exit(1);
        }
        return;
    }
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let parsed = match parse_studio_cli(&raw_args) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("niridesk-studio CLI error: {err}");
            process::exit(2);
        }
    };

    if let Err(err) = run_studio(parsed) {
        eprintln!("niridesk-studio error: {err}");
        process::exit(1);
    }
}
