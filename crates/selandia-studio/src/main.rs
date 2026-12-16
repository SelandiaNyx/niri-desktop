//! Binary entrypoint for `selandia-studio`, the All-in-One GTK4 OS configuration and runtime hub.
//!
//! Parses CLI options via `selandia_studio::parse_studio_cli` and launches the GTK4 application
//! via `selandia_studio::run_studio`, mapping bad CLI arguments to exit code `2` and runtime errors to `1`.
//! Does NOT own the 10 Studio UI domains (`domains/`), styling (`style.rs`), or `selandia-sys` backends.

use std::env;
use std::process;

use selandia_studio::{parse_studio_cli, run_studio};

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let parsed = match parse_studio_cli(&raw_args) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("selandia-studio CLI error: {err}");
            process::exit(2);
        }
    };

    if let Err(err) = run_studio(parsed) {
        eprintln!("selandia-studio error: {err}");
        process::exit(1);
    }
}
