//! CLI entry point for `selandia-stage`.
//!
//! Dispatches `--help`, `--version`, `--self-test`, `--smoke-nested`, and daemon mode while
//! keeping zero GTK/GDK/libmpv dependencies in the binary.

use std::process::ExitCode;

use selandia_stage::{
    STAGE_HELP, StageRunMode, parse_stage_cli, run_daemon, run_self_test, run_smoke_nested,
};

fn main() -> ExitCode {
    let mode = match parse_stage_cli(std::env::args().skip(1)) {
        Ok(mode) => mode,
        Err(err) => {
            eprintln!("selandia-stage: {err}");
            return ExitCode::from(2);
        }
    };

    match mode {
        StageRunMode::Help => {
            print!("{STAGE_HELP}");
            ExitCode::SUCCESS
        }
        StageRunMode::Version => {
            println!("selandia-stage {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        StageRunMode::SelfTest => match run_self_test() {
            Ok(report) => match serde_json::to_string_pretty(&report) {
                Ok(json) => {
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("selandia-stage: failed to serialize self-test report: {err}");
                    ExitCode::FAILURE
                }
            },
            Err(err) => {
                eprintln!("selandia-stage: {err}");
                ExitCode::FAILURE
            }
        },
        StageRunMode::SmokeNested(opts) => match run_smoke_nested(&opts) {
            Ok(_) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("selandia-stage: smoke-nested failed: {err}");
                ExitCode::FAILURE
            }
        },
        StageRunMode::Daemon(opts) => match run_daemon(&opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("selandia-stage: daemon failed: {err}");
                ExitCode::FAILURE
            }
        },
    }
}
