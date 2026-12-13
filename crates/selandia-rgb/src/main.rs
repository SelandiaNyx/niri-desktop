use std::io::{ErrorKind, Write};
use std::process::ExitCode;

use selandia_rgb::{RgbError, execute_cli, parse_cli};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_cli(&args) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("selandia-rgb: {err}");
            return ExitCode::from(2);
        }
    };

    match execute_cli(command) {
        Ok(output) => {
            if !output.is_empty()
                && let Err(err) = writeln!(std::io::stdout(), "{output}")
                && err.kind() != ErrorKind::BrokenPipe
            {
                eprintln!("selandia-rgb: stdout error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err @ RgbError::Cli(_)) => {
            eprintln!("selandia-rgb: {err}");
            ExitCode::from(2)
        }
        Err(err) => {
            eprintln!("selandia-rgb: {err}");
            ExitCode::FAILURE
        }
    }
}
