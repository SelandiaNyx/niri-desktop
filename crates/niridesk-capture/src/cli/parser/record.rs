//! Recorder-only argument parsing. The managed parent token lives on the
//! argv contract, so older binaries reject it before any screen capture.
//! No output is opened and no desktop service is contacted while parsing.

use super::{CaptureError, CliCommand, PathBuf, take_required_value, validate_non_empty_no_nul};
use crate::recorder::{RecordArgs, RecordCodecArg, RecordTargetArg};

fn parent_identity(raw: &str) -> Result<(u64, u64), CaptureError> {
    let invalid = || CaptureError::Cli("invalid recording directory identity".into());
    let (dev, ino) = raw.split_once(':').ok_or_else(invalid)?;
    if ![dev, ino]
        .iter()
        .all(|s| !s.is_empty() && s.bytes().all(|x| x.is_ascii_digit()))
    {
        return Err(invalid());
    }
    Ok((
        dev.parse().map_err(|_| invalid())?,
        ino.parse().map_err(|_| invalid())?,
    ))
}

pub(super) fn parse_record_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
    let mut cfg = RecordArgs::default();
    let mut has_target = false;
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if (matches!(tok, "--target" | "-t") || tok.starts_with("--target="))
            && std::mem::replace(&mut has_target, true)
        {
            return Err(CaptureError::Cli("choose one recording source".into()));
        }
        if let Some(val) = tok.strip_prefix("--managed-v1=") {
            if cfg.reviewed_parent.replace(parent_identity(val)?).is_some() {
                return Err(CaptureError::Cli(
                    "repeated recording directory identity".into(),
                ));
            }
        } else if let Some(val) = tok.strip_prefix("--target=") {
            cfg.target =
                RecordTargetArg::from_cli_str(&validate_non_empty_no_nul(val, "--target")?);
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
    if cfg.reviewed_parent.is_some()
        && (!cfg.json || cfg.check || !has_target || cfg.output.is_none())
    {
        return Err(CaptureError::Cli("incomplete recording contract".into()));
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

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(argv: &[&str]) -> Result<CliCommand, CaptureError> {
        parse_record_args(&argv.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn window_and_monitor_selection_cannot_silently_change() {
        for second in ["--target=screen", "--target=other", "--target=portal"] {
            assert!(parse(&["--target", "window", second]).is_err());
            assert!(parse(&[second, "-t", "focused"]).is_err());
        }
    }

    #[test]
    fn only_full_managed_requests_can_confirm_a_parent() {
        let mut args = vec![
            "--managed-v1=3:99",
            "--json",
            "--target=focused",
            "--output=fixture.mp4",
        ];
        let CliCommand::Record(config) = parse(&args).unwrap() else {
            panic!()
        };
        assert_eq!(config.reviewed_parent, Some((3, 99)));
        assert_eq!(config.target, RecordTargetArg::FocusedWindow);
        for bad in ["", "3:99:", "3:", "a:b", "3:+1", "3:18446744073709551616"] {
            assert!(parent_identity(bad).is_err());
        }
        assert!(parse(&args[..3]).is_err());
        assert!(parse(&args[0..1]).is_err());
        args.push("--managed-v1=3:13");
        assert!(parse(&args).is_err());
        args.pop();
        args.push("--check");
        assert!(parse(&args).is_err());
    }
}
