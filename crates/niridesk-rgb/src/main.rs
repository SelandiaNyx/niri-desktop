//! Binary entrypoint for `niridesk-rgb`, the hardware ARGB/RGB controller CLI.
//!
//! Delegates CLI parsing (`parse_cli`) and execution (`execute_cli`) to `niridesk_rgb`, handling
//! broken stdout pipes cleanly and mapping `RgbError::Cli` to exit code `2` and runtime errors to `1`.
//! Does NOT own hidraw probing or vendor protocols (`niridesk_rgb`); missing hardware or udev
//! permissions degrade gracefully inside `niridesk_rgb` without breaking the desktop session.

use std::io::{ErrorKind, Write};
use std::process::ExitCode;

use niridesk_rgb::{RgbError, execute_cli, parse_cli};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_cli(&args) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("niridesk-rgb: {err}");
            return ExitCode::from(2);
        }
    };

    match execute_cli(command) {
        Ok(output) => {
            if !output.is_empty()
                && let Err(err) = writeln!(std::io::stdout(), "{output}")
                && err.kind() != ErrorKind::BrokenPipe
            {
                eprintln!("niridesk-rgb: stdout error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err @ RgbError::Cli(_)) => {
            eprintln!("niridesk-rgb: {err}");
            ExitCode::from(2)
        }
        Err(err) => {
            eprintln!("niridesk-rgb: {err}");
            ExitCode::FAILURE
        }
    }
}
