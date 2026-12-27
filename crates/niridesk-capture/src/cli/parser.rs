//! Strict CLI argument parser for `niridesk-capture`.
//!
//! - **What this file owns**: [`parse_cli_args`] and per-subcommand parsers for `region`,
//!   `screen`, `window`, `edit`, `pin`, and `record`.
//! - **Does NOT own**: Public data structs (`mod.rs`) or capture execution.
//! - **Hardening invariants**: Rejects empty required values, whitespace-only strings, all
//!   C0/DEL/C1 control characters (including NUL `\0`), and the canonical 17 Bidi/invisible
//!   format scalars; keeps `--save ""` and `--save=` symmetric as `SaveTarget::DefaultDir`,
//!   keeps `--save -dash.png` and `--save=-dash.png` symmetric as explicit paths, and prevents
//!   required-value flags (e.g. `--output --json`) from swallowing flag-like tokens.

use std::path::PathBuf;

use crate::error::CaptureError;
use crate::pin_window::{parse_opacity_milli, parse_scale_milli};
use crate::recorder::{RecordArgs, RecordCodecArg, RecordTargetArg};

use super::{CliCommand, EditArgs, PinArgs, RegionArgs, SaveTarget, ScreenArgs, WindowArgs};

fn validate_non_empty_no_nul(raw: &str, context: &str) -> Result<String, CaptureError> {
    if raw.trim().is_empty()
        || raw
            .chars()
            .any(|ch| ch.is_control() || crate::sanitize::is_bidi_or_invisible_format(ch))
    {
        return Err(CaptureError::Cli(format!(
            "{context} must be non-empty without whitespace-only, control, or Bidi format characters"
        )));
    }
    Ok(raw.to_string())
}

/// Return `true` when `tok` looks like a CLI flag rather than a dash-prefixed filename or number.
fn is_flag_like(tok: &str) -> bool {
    tok.starts_with("--")
        || (tok.len() == 2 && tok.starts_with('-') && tok.as_bytes()[1].is_ascii_alphabetic())
}

/// Parse CLI arguments (excluding `argv[0]`).
pub fn parse_cli_args<I, S>(args: I) -> Result<CliCommand, CaptureError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let tokens: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    if tokens.is_empty() {
        return Ok(CliCommand::Help);
    }

    match tokens[0].as_str() {
        "-h" | "--help" | "help" => Ok(CliCommand::Help),
        "-V" | "--version" | "version" => Ok(CliCommand::Version),
        "--self-test" | "self-test" => {
            let mut json = false;
            for tok in &tokens[1..] {
                match tok.as_str() {
                    "--json" => json = true,
                    "-h" | "--help" => return Ok(CliCommand::Help),
                    other => {
                        return Err(CaptureError::Cli(format!(
                            "unexpected argument '{other}' for --self-test"
                        )));
                    }
                }
            }
            Ok(CliCommand::SelfTest { json })
        }
        "region" => parse_region_args(&tokens[1..]),
        "screen" => parse_screen_args(&tokens[1..]),
        "window" => parse_window_args(&tokens[1..]),
        "edit" => parse_edit_args(&tokens[1..]),
        "pin" => parse_pin_args(&tokens[1..]),
        "record" => parse_record_args(&tokens[1..]),
        other => Err(CaptureError::Cli(format!(
            "unknown subcommand '{other}' (expected region, screen, window, edit, pin, record, or --self-test)"
        ))),
    }
}

fn take_optional_save_path(tokens: &[String], idx: &mut usize) -> Result<SaveTarget, CaptureError> {
    if let Some(next) = tokens.get(*idx + 1)
        && !is_flag_like(next)
    {
        *idx += 1;
        return parse_save_eq_value(next);
    }
    Ok(SaveTarget::DefaultDir)
}

fn take_required_value(
    tokens: &[String],
    idx: &mut usize,
    flag: &str,
) -> Result<String, CaptureError> {
    let Some(next) = tokens.get(*idx + 1) else {
        return Err(CaptureError::Cli(format!("flag '{flag}' requires a value")));
    };
    if is_flag_like(next) {
        return Err(CaptureError::Cli(format!(
            "flag '{flag}' requires a value (got flag '{next}')"
        )));
    }
    *idx += 1;
    validate_non_empty_no_nul(next, flag)
}

fn parse_save_eq_value(path: &str) -> Result<SaveTarget, CaptureError> {
    if path.is_empty() {
        return Ok(SaveTarget::DefaultDir);
    }
    let clean = validate_non_empty_no_nul(path, "--save path")?;
    Ok(SaveTarget::Path(PathBuf::from(clean)))
}

fn parse_region_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
    let mut annotate = false;
    let mut ocr = false;
    let mut qr = false;
    let mut pin = false;
    let mut copy_explicit = false;
    let mut save = SaveTarget::None;
    let mut json = false;
    let mut output_name = None;
    let mut show_cursor = false;
    let mut ocr_lang = None;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if let Some(path) = tok.strip_prefix("--save=") {
            save = parse_save_eq_value(path)?;
        } else if let Some(out) = tok.strip_prefix("--output=") {
            output_name = Some(validate_non_empty_no_nul(out, "--output")?);
        } else if let Some(lang) = tok.strip_prefix("--lang=") {
            ocr_lang = Some(validate_non_empty_no_nul(lang, "--lang")?);
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--annotate" | "-a" => annotate = true,
                "--ocr" => ocr = true,
                "--qr" => qr = true,
                "--pin" | "-p" => pin = true,
                "--copy" | "-c" => copy_explicit = true,
                "--save" | "-s" => save = take_optional_save_path(tokens, &mut i)?,
                "--json" => json = true,
                "--cursor" => show_cursor = true,
                "--output" | "-o" => output_name = Some(take_required_value(tokens, &mut i, tok)?),
                "--lang" | "-l" => ocr_lang = Some(take_required_value(tokens, &mut i, tok)?),
                other => {
                    return Err(CaptureError::Cli(format!(
                        "unexpected argument '{other}' for 'region'"
                    )));
                }
            }
        }
        i += 1;
    }

    // Default behavior when no explicit output/action flag was passed:
    // save to default screenshots directory and copy image to clipboard.
    let (copy, save) = if !copy_explicit && !save.is_enabled() && !ocr && !qr && !pin {
        (true, SaveTarget::DefaultDir)
    } else {
        (copy_explicit, save)
    };

    Ok(CliCommand::Region(RegionArgs {
        annotate,
        ocr,
        qr,
        pin,
        copy,
        save,
        json,
        output_name,
        show_cursor,
        ocr_lang,
    }))
}

fn parse_screen_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
    let mut qr = false;
    let mut pin = false;
    let mut copy_explicit = false;
    let mut save = SaveTarget::None;
    let mut json = false;
    let mut output_name = None;
    let mut show_cursor = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if let Some(path) = tok.strip_prefix("--save=") {
            save = parse_save_eq_value(path)?;
        } else if let Some(out) = tok.strip_prefix("--output=") {
            output_name = Some(validate_non_empty_no_nul(out, "--output")?);
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--qr" => qr = true,
                "--pin" | "-p" => pin = true,
                "--copy" | "-c" => copy_explicit = true,
                "--save" | "-s" => save = take_optional_save_path(tokens, &mut i)?,
                "--json" => json = true,
                "--cursor" => show_cursor = true,
                "--output" | "-o" => output_name = Some(take_required_value(tokens, &mut i, tok)?),
                other => {
                    return Err(CaptureError::Cli(format!(
                        "unexpected argument '{other}' for 'screen'"
                    )));
                }
            }
        }
        i += 1;
    }

    let (copy, save) = if !copy_explicit && !save.is_enabled() && !qr && !pin {
        (true, SaveTarget::DefaultDir)
    } else {
        (copy_explicit, save)
    };

    Ok(CliCommand::Screen(ScreenArgs {
        qr,
        pin,
        copy,
        save,
        json,
        output_name,
        show_cursor,
    }))
}

fn parse_window_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
    let mut qr = false;
    let mut pin = false;
    let mut copy_explicit = false;
    let mut save = SaveTarget::None;
    let mut json = false;
    let mut show_cursor = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if let Some(path) = tok.strip_prefix("--save=") {
            save = parse_save_eq_value(path)?;
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--qr" => qr = true,
                "--pin" | "-p" => pin = true,
                "--copy" | "-c" => copy_explicit = true,
                "--save" | "-s" => save = take_optional_save_path(tokens, &mut i)?,
                "--json" => json = true,
                "--cursor" => show_cursor = true,
                other => {
                    return Err(CaptureError::Cli(format!(
                        "unexpected argument '{other}' for 'window'"
                    )));
                }
            }
        }
        i += 1;
    }

    let (copy, save) = if !copy_explicit && !save.is_enabled() && !qr && !pin {
        (true, SaveTarget::DefaultDir)
    } else {
        (copy_explicit, save)
    };

    Ok(CliCommand::Window(WindowArgs {
        qr,
        pin,
        copy,
        save,
        json,
        show_cursor,
    }))
}

fn parse_edit_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
    let mut file: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut copy = false;
    let mut qr = false;
    let mut pin = false;
    let mut json = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if let Some(out) = tok.strip_prefix("--output=") {
            output = Some(PathBuf::from(validate_non_empty_no_nul(out, "--output")?));
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--output" | "-o" => {
                    output = Some(PathBuf::from(take_required_value(tokens, &mut i, tok)?));
                }
                "--copy" | "-c" => copy = true,
                "--qr" => qr = true,
                "--pin" | "-p" => pin = true,
                "--json" => json = true,
                other if other.starts_with('-') => {
                    return Err(CaptureError::Cli(format!(
                        "unexpected flag '{other}' for 'edit'"
                    )));
                }
                positional => {
                    if file.is_some() {
                        return Err(CaptureError::Cli(format!(
                            "unexpected extra file argument '{positional}' for 'edit'"
                        )));
                    }
                    let clean = validate_non_empty_no_nul(positional, "edit <FILE>")?;
                    file = Some(PathBuf::from(clean));
                }
            }
        }
        i += 1;
    }

    let Some(file) = file else {
        return Err(CaptureError::Cli(
            "'edit' requires an input image <FILE> path".into(),
        ));
    };

    Ok(CliCommand::Edit(EditArgs {
        file,
        output,
        copy,
        qr,
        pin,
        json,
    }))
}

fn parse_pin_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
    let mut file: Option<PathBuf> = None;
    let mut opacity_milli: Option<u16> = None;
    let mut scale_milli: Option<u16> = None;
    let mut json = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if let Some(val) = tok.strip_prefix("--opacity=") {
            opacity_milli = Some(parse_opacity_milli(val)?);
        } else if let Some(val) = tok.strip_prefix("--scale=") {
            scale_milli = Some(parse_scale_milli(val)?);
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--opacity" => {
                    let val = take_required_value(tokens, &mut i, tok)?;
                    opacity_milli = Some(parse_opacity_milli(&val)?);
                }
                "--scale" => {
                    let val = take_required_value(tokens, &mut i, tok)?;
                    scale_milli = Some(parse_scale_milli(&val)?);
                }
                "--json" => json = true,
                other if other.starts_with('-') => {
                    return Err(CaptureError::Cli(format!(
                        "unexpected flag '{other}' for 'pin'"
                    )));
                }
                positional => {
                    if file.is_some() {
                        return Err(CaptureError::Cli(format!(
                            "unexpected extra file argument '{positional}' for 'pin'"
                        )));
                    }
                    let clean = validate_non_empty_no_nul(positional, "pin <FILE>")?;
                    file = Some(PathBuf::from(clean));
                }
            }
        }
        i += 1;
    }

    let Some(file) = file else {
        return Err(CaptureError::Cli(
            "'pin' requires an input image <FILE> path".into(),
        ));
    };

    Ok(CliCommand::Pin(PinArgs {
        file,
        opacity_milli,
        scale_milli,
        json,
    }))
}

fn parse_record_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
    let mut cfg = RecordArgs::default();
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if let Some(val) = tok.strip_prefix("--target=") {
            cfg.target = RecordTargetArg::from_cli_str(&validate_non_empty_no_nul(val, "--target")?);
        } else if let Some(val) = tok.strip_prefix("--fps=") {
            cfg.fps = parse_record_fps(val)?;
        } else if let Some(val) = tok.strip_prefix("--codec=") {
            cfg.codec = RecordCodecArg::from_cli_str(val)?;
        } else if let Some(val) = tok.strip_prefix("--audio=") {
            apply_audio_spec(&mut cfg, val)?;
        } else if let Some(val) = tok.strip_prefix("--output=") {
            cfg.output = Some(PathBuf::from(validate_non_empty_no_nul(val, "--output")?));
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--target" | "-t" => {
                    cfg.target =
                        RecordTargetArg::from_cli_str(&take_required_value(tokens, &mut i, tok)?);
                }
                "--fps" | "-f" => {
                    cfg.fps = parse_record_fps(&take_required_value(tokens, &mut i, tok)?)?;
                }
                "--codec" | "-k" => {
                    cfg.codec =
                        RecordCodecArg::from_cli_str(&take_required_value(tokens, &mut i, tok)?)?;
                }
                "--audio" | "-a" => {
                    apply_audio_spec(&mut cfg, &take_required_value(tokens, &mut i, tok)?)?;
                }
                "--output" | "-o" => {
                    cfg.output = Some(PathBuf::from(take_required_value(tokens, &mut i, tok)?));
                }
                "--cursor" => cfg.show_cursor = true,
                "--no-cursor" => cfg.show_cursor = false,
                "--check" => cfg.check = true,
                "--json" => cfg.json = true,
                other => {
                    return Err(CaptureError::Cli(format!(
                        "unexpected argument '{other}' for 'record'"
                    )));
                }
            }
        }
        i += 1;
    }
    Ok(CliCommand::Record(cfg))
}

fn parse_record_fps(raw: &str) -> Result<u32, CaptureError> {
    let fps: u32 = raw
        .trim()
        .parse()
        .map_err(|_| CaptureError::Cli(format!("invalid --fps '{raw}'")))?;
    if !(1..=240).contains(&fps) {
        return Err(CaptureError::Cli(format!(
            "--fps must be between 1 and 240, got {fps}"
        )));
    }
    Ok(fps)
}

fn apply_audio_spec(cfg: &mut RecordArgs, raw: &str) -> Result<(), CaptureError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "off" => {
            cfg.include_desktop_audio = false;
            cfg.include_microphone = false;
        }
        "desktop" | "output" => {
            cfg.include_desktop_audio = true;
            cfg.include_microphone = false;
        }
        "mic" | "input" | "microphone" => {
            cfg.include_desktop_audio = false;
            cfg.include_microphone = true;
        }
        "both" | "all" => {
            cfg.include_desktop_audio = true;
            cfg.include_microphone = true;
        }
        other => {
            return Err(CaptureError::Cli(format!(
                "invalid --audio '{other}' (expected none, desktop, mic, or both)"
            )));
        }
    }
    Ok(())
}
