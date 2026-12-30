//! Dispatch the capture CLI. Parse all arguments before touching a display
//! or output. One fallible stdout path serves both terminal and controller,
//! including an owner disconnect during final movie publication.

mod console;

use niridesk_capture::{
    CaptureError, CaptureResult, CliCommand, capture_window_with_receipt, execute_edit,
    execute_pin, execute_record, execute_region_capture, execute_screen_capture, parse_cli_args,
    run_record_check, run_self_test,
};
use niridesk_design::UiLocale;
use std::{
    env,
    io::{self, Write},
    process::ExitCode,
};

fn main() -> ExitCode {
    run().unwrap_or(ExitCode::FAILURE)
}

fn run() -> io::Result<ExitCode> {
    let locale = UiLocale::from_env();
    // os arguments and user-selected filenames may not be UTF-8. Neither
    // panicking nor replacing bytes is safe for a destination path.
    let args = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| CaptureError::Cli("invalid UTF-8".into()))
        })
        .collect::<Result<Vec<_>, _>>();
    let cmd = match args.and_then(parse_cli_args) {
        Ok(c) => c,
        Err(err) => {
            let mut stderr = io::stderr().lock();
            writeln!(
                stderr,
                "{}\n\n{}",
                console::diagnostic(locale, &err),
                console::help(locale)
            )?;
            return Ok(ExitCode::from(2));
        }
    };
    let mut out = io::stdout();
    let mut status = ExitCode::SUCCESS;
    match cmd {
        CliCommand::Help => write!(out, "{}", console::help(locale))?,
        CliCommand::Version => writeln!(out, "niridesk-capture {}", env!("CARGO_PKG_VERSION"))?,
        CliCommand::SelfTest { json } => match run_self_test() {
            Ok(report) => {
                if json {
                    console::json(&mut out, &report)?;
                } else {
                    console::checks(&mut out, locale, &report)?;
                }
            }
            Err(err) => status = console::failure(locale, &err)?,
        },
        CliCommand::Record(args) if args.check => {
            let report = run_record_check(args.codec);
            if args.json {
                console::json(&mut out, &report)?;
            } else {
                console::capabilities(&mut out, locale, &report)?;
            }
            if !report.encoder_available {
                status = ExitCode::FAILURE;
            }
        }
        CliCommand::Record(args) => match execute_record(&args) {
            Ok(report) => {
                if args.json {
                    console::json(&mut out, &report)?;
                } else {
                    console::path(&mut out, &report.output_path)?;
                }
            }
            Err(err) => status = console::failure(locale, &err)?,
        },
        CliCommand::Region(args) => {
            status = finish(locale, "region", args.json, execute_region_capture(&args))?
        }
        CliCommand::Screen(args) => {
            status = finish(locale, "screen", args.json, execute_screen_capture(&args))?
        }
        CliCommand::Window(args) => match capture_window_with_receipt(&args) {
            Ok(receipt) => {
                if args.json {
                    console::json(&mut out, &receipt)?;
                } else {
                    console::capture(&mut out, locale, &receipt.capture)?;
                    if args.copy && !receipt.capture.copied_image {
                        writeln!(
                            io::stderr().lock(),
                            "{}",
                            niridesk_design::tr(
                                locale,
                                "图片已保存，但未能复制到剪贴板。",
                                "The image was saved, but the clipboard copy failed.",
                            )
                        )?;
                    }
                }
            }
            Err(err) => status = finish(locale, args.mode(), args.json, Err(err))?,
        },
        CliCommand::Edit(args) => status = finish(locale, "edit", args.json, execute_edit(&args))?,
        CliCommand::Pin(args) => status = finish(locale, "pin", args.json, execute_pin(&args))?,
    }
    out.flush()?;
    Ok(status)
}

fn finish(
    locale: UiLocale,
    mode: &str,
    json: bool,
    result: Result<CaptureResult, CaptureError>,
) -> io::Result<ExitCode> {
    let mut out = io::stdout().lock();
    match result {
        Ok(value) => {
            if json {
                console::json(&mut out, &value)?;
            } else {
                console::capture(&mut out, locale, &value)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(CaptureError::Cancelled) if json => {
            console::json(&mut out, &CaptureResult::cancelled(mode))?;
            Ok(ExitCode::FAILURE)
        }
        Err(err) => console::failure(locale, &err),
    }
}
