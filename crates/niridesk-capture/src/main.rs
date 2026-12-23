//! CLI binary entry point for `niridesk-capture`.

use std::env;
use std::process::ExitCode;

use niridesk_capture::{
    CLI_HELP_TEXT, CaptureError, CaptureResult, CliCommand, execute_edit, execute_pin,
    execute_record, execute_region_capture, execute_screen_capture, execute_window_capture,
    parse_cli_args, run_record_check, run_self_test,
};

fn main() -> ExitCode {
    let cmd = match parse_cli_args(env::args().skip(1)) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: {err}\n\n{CLI_HELP_TEXT}");
            return ExitCode::from(2);
        }
    };

    match cmd {
        CliCommand::Help => {
            print!("{CLI_HELP_TEXT}");
            ExitCode::SUCCESS
        }
        CliCommand::Version => {
            println!("niridesk-capture {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliCommand::SelfTest { json } => match run_self_test() {
            Ok(report) => {
                if json {
                    if let Ok(text) = serde_json::to_string_pretty(&report) {
                        println!("{text}");
                    }
                } else {
                    println!("niridesk-capture --self-test: PASS ({} checks)", report.checks.len());
                    for chk in &report.checks {
                        println!("  [PASS] {}: {}", chk.name, chk.detail);
                    }
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("niridesk-capture --self-test: FAIL ({err})");
                ExitCode::FAILURE
            }
        },
        CliCommand::Region(args) => handle_capture_result("region", args.json, execute_region_capture(&args)),
        CliCommand::Screen(args) => handle_capture_result("screen", args.json, execute_screen_capture(&args)),
        CliCommand::Window(args) => handle_capture_result("window", args.json, execute_window_capture(&args)),
        CliCommand::Edit(args) => handle_capture_result("edit", args.json, execute_edit(&args)),
        CliCommand::Pin(args) => handle_capture_result("pin", args.json, execute_pin(&args)),
        CliCommand::Record(args) => {
            if args.check {
                let report = run_record_check(args.codec);
                if args.json {
                    if let Ok(text) = serde_json::to_string_pretty(&report) {
                        println!("{text}");
                    }
                } else {
                    println!(
                        "ffmpeg={} backend={} encoder={} driver={} node={} portal={}",
                        report.ffmpeg_available,
                        report.backend,
                        report.ffmpeg_encoder,
                        report.driver.as_deref().unwrap_or("none"),
                        report
                            .render_node
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "none".to_string()),
                        report.portal_screencast_available
                    );
                }
                return if report.ffmpeg_available {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            match execute_record(&args) {
                Ok(report) => {
                    if args.json {
                        if let Ok(text) = serde_json::to_string_pretty(&report) {
                            println!("{text}");
                        }
                    } else {
                        println!("{}", report.output_path.display());
                    }
                    ExitCode::SUCCESS
                }
                Err(CaptureError::Cancelled) => ExitCode::FAILURE,
                Err(err) => {
                    eprintln!("niridesk-capture (record) failed: {err}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

fn handle_capture_result(
    mode: &str,
    emit_json: bool,
    res: Result<CaptureResult, CaptureError>,
) -> ExitCode {
    match res {
        Ok(outcome) => {
            if emit_json {
                if let Ok(text) = serde_json::to_string_pretty(&outcome) {
                    println!("{text}");
                }
            } else {
                if let Some(ref path) = outcome.saved_path {
                    println!("{}", path.display());
                }
                if let Some(ref ocr_text) = outcome.ocr_text
                    && !ocr_text.is_empty()
                {
                    println!("{ocr_text}");
                }
                if let Some(ref qr_text) = outcome.qr_text
                    && !qr_text.is_empty()
                {
                    println!("{qr_text}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(CaptureError::Cancelled) => {
            if emit_json
                && let Ok(text) = serde_json::to_string_pretty(&CaptureResult::cancelled(mode))
            {
                println!("{text}");
            }
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("niridesk-capture ({mode}) failed: {err}");
            ExitCode::FAILURE
        }
    }
}
