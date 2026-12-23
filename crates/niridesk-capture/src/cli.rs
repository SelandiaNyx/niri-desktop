//! Zero-dependency CLI parser and structured JSON output contract for `niridesk-capture`.
//!
//! Supported invocations:
//! - `niridesk-capture region [--annotate] [--ocr] [--qr] [--pin] [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor]`
//! - `niridesk-capture screen [--qr] [--pin] [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor]`
//! - `niridesk-capture window [--qr] [--pin] [--copy] [--save [PATH]] [--json] [--cursor]`
//! - `niridesk-capture edit <FILE> [--output <PATH>] [--copy] [--qr] [--pin] [--json]`
//! - `niridesk-capture pin <FILE> [--opacity <0.25..=1.0>] [--scale <0.25..=4.0>] [--json]`
//! - `niridesk-capture record [--target <TARGET>] [--fps <FPS>] [--codec <CODEC>] [--audio <SPEC>] [--output <PATH>] [--cursor|--no-cursor] [--check] [--json]`
//! - `niridesk-capture --self-test [--json]`

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;
use crate::pin_window::{parse_opacity_milli, parse_scale_milli};
use crate::recorder::{RecordArgs, RecordCodecArg, RecordTargetArg};

/// Save destination requested by `--save [PATH]` or default policy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveTarget {
    /// Do not write a PNG file to disk.
    #[default]
    None,
    /// Save atomically to `~/Pictures/Screenshots/Screenshot_<timestamp>.png`.
    DefaultDir,
    /// Save atomically to an explicit file path (or directory if path ends with `/` / is a dir).
    Path(PathBuf),
}

impl SaveTarget {
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Options for interactive `niridesk-capture region`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionArgs {
    pub annotate: bool,
    pub ocr: bool,
    pub qr: bool,
    pub pin: bool,
    pub copy: bool,
    pub save: SaveTarget,
    pub json: bool,
    pub output_name: Option<String>,
    pub show_cursor: bool,
    pub ocr_lang: Option<String>,
}

/// Options for non-interactive `niridesk-capture screen`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenArgs {
    pub qr: bool,
    pub pin: bool,
    pub copy: bool,
    pub save: SaveTarget,
    pub json: bool,
    pub output_name: Option<String>,
    pub show_cursor: bool,
}

/// Options for focused-window `niridesk-capture window`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowArgs {
    pub qr: bool,
    pub pin: bool,
    pub copy: bool,
    pub save: SaveTarget,
    pub json: bool,
    pub show_cursor: bool,
}

/// Options for standalone image annotation `niridesk-capture edit <FILE>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditArgs {
    pub file: PathBuf,
    pub output: Option<PathBuf>,
    pub copy: bool,
    pub qr: bool,
    pub pin: bool,
    pub json: bool,
}

/// Options for borderless floating sticker `niridesk-capture pin <FILE>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinArgs {
    pub file: PathBuf,
    /// Optional clamped initial opacity in permille (`250..=1000`).
    pub opacity_milli: Option<u16>,
    /// Optional clamped initial zoom scale in permille (`250..=4000`).
    pub scale_milli: Option<u16>,
    pub json: bool,
}

/// Parsed top-level CLI command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Region(RegionArgs),
    Screen(ScreenArgs),
    Window(WindowArgs),
    Edit(EditArgs),
    Pin(PinArgs),
    Record(RecordArgs),
    SelfTest { json: bool },
    Help,
    Version,
}

/// Logical geometry emitted in `--json` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeometryJson {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Physical pixel dimensions emitted in `--json` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimensionsJson {
    pub width: u32,
    pub height: u32,
}

/// Structured machine-readable output emitted when `--json` is passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureResult {
    pub mode: String,
    pub geometry: Option<GeometryJson>,
    pub physical_size: Option<DimensionsJson>,
    pub saved_path: Option<PathBuf>,
    pub copied_image: bool,
    pub ocr_text: Option<String>,
    pub ocr_language: Option<String>,
    pub copied_ocr_text: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_summary: Option<String>,
    #[serde(default)]
    pub copied_qr_text: bool,
    #[serde(default)]
    pub pinned: bool,
    pub annotations_count: usize,
    pub cancelled: bool,
}

impl CaptureResult {
    pub fn cancelled(mode: &str) -> Self {
        Self {
            mode: mode.to_string(),
            geometry: None,
            physical_size: None,
            saved_path: None,
            copied_image: false,
            ocr_text: None,
            ocr_language: None,
            copied_ocr_text: false,
            qr_text: None,
            qr_kind: None,
            qr_summary: None,
            copied_qr_text: false,
            pinned: false,
            annotations_count: 0,
            cancelled: true,
        }
    }
}

/// Usage banner shown for `--help` / `-h`.
pub const CLI_HELP_TEXT: &str = "\
niridesk-capture — Pure-Rust Wayland screenshot, magnetic snap, annotation, pin, OCR & QR suite

USAGE:
  niridesk-capture region [--annotate] [--ocr] [--qr] [--pin] [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor] [--lang <SPEC>]
  niridesk-capture screen [--qr] [--pin] [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor]
  niridesk-capture window [--qr] [--pin] [--copy] [--save [PATH]] [--json] [--cursor]
  niridesk-capture edit <FILE> [--output <PATH>] [--copy] [--qr] [--pin] [--json]
  niridesk-capture pin <FILE> [--opacity <0.25..=1.0>] [--scale <0.25..=4.0>] [--json]
  niridesk-capture record [--target <TARGET>] [--fps <FPS>] [--codec <CODEC>] [--audio <SPEC>] [--output <PATH>] [--cursor|--no-cursor] [--check] [--json]
  niridesk-capture --self-test [--json]

FLAGS:
  --target <VAL>    Recording target: screen, portal, focused, or connector name
  --fps <VAL>       Target recording frame rate (1..=240, default: 60)
  --codec <VAL>     Video codec: auto, av1, hevc, or h264 (default: auto)
  --audio <SPEC>    Audio sources: none, desktop, mic, or both (default: desktop)
  --no-cursor       Hide hardware cursor during recording
  --check           Probe ffmpeg, render node, encoder & ScreenCast portal without recording
  --annotate        Open vector annotation & privacy redaction toolbar after selection
  --ocr             Run offline Tesseract OCR (chi_sim+eng -> eng fallback) and copy text
  --qr              Run offline QR/barcode scan (optional zbarimg) and copy payload text
  --pin             Pin the captured/edited image to a borderless floating sticker window
  --opacity <VAL>   Initial floating sticker opacity for 'pin' (0.25..=1.0 or 25%..=100%)
  --scale <VAL>     Initial floating sticker scale for 'pin' (0.25..=4.0 or 25%..=400%)
  --copy            Copy final PNG to Wayland clipboard via wl-copy
  --save [PATH]     Atomically save PNG (defaults to ~/Pictures/Screenshots/Screenshot_<ts>.png)
  --output <VAL>    Output monitor name (region/screen) or output file path (edit)
  --cursor          Composite hardware cursor onto captured frame
  --lang <SPEC>     Preferred Tesseract OCR language spec (default: auto chi_sim+eng)
  --json            Emit machine-readable JSON result to stdout
  --self-test       Run deterministic headless verification suite and exit
  -h, --help        Show this help text
  -V, --version     Show version
";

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

fn take_optional_save_path(tokens: &[String], idx: &mut usize) -> SaveTarget {
    if let Some(next) = tokens.get(*idx + 1)
        && !next.starts_with('-')
    {
        *idx += 1;
        return SaveTarget::Path(PathBuf::from(next));
    }
    SaveTarget::DefaultDir
}

fn take_required_value(tokens: &[String], idx: &mut usize, flag: &str) -> Result<String, CaptureError> {
    let Some(next) = tokens.get(*idx + 1) else {
        return Err(CaptureError::Cli(format!("flag '{flag}' requires a value")));
    };
    *idx += 1;
    Ok(next.clone())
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
            save = if path.is_empty() {
                SaveTarget::DefaultDir
            } else {
                SaveTarget::Path(PathBuf::from(path))
            };
        } else if let Some(out) = tok.strip_prefix("--output=") {
            output_name = Some(out.to_string());
        } else if let Some(lang) = tok.strip_prefix("--lang=") {
            ocr_lang = Some(lang.to_string());
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--annotate" | "-a" => annotate = true,
                "--ocr" => ocr = true,
                "--qr" => qr = true,
                "--pin" | "-p" => pin = true,
                "--copy" | "-c" => copy_explicit = true,
                "--save" | "-s" => save = take_optional_save_path(tokens, &mut i),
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
            save = if path.is_empty() {
                SaveTarget::DefaultDir
            } else {
                SaveTarget::Path(PathBuf::from(path))
            };
        } else if let Some(out) = tok.strip_prefix("--output=") {
            output_name = Some(out.to_string());
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--qr" => qr = true,
                "--pin" | "-p" => pin = true,
                "--copy" | "-c" => copy_explicit = true,
                "--save" | "-s" => save = take_optional_save_path(tokens, &mut i),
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
            save = if path.is_empty() {
                SaveTarget::DefaultDir
            } else {
                SaveTarget::Path(PathBuf::from(path))
            };
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--qr" => qr = true,
                "--pin" | "-p" => pin = true,
                "--copy" | "-c" => copy_explicit = true,
                "--save" | "-s" => save = take_optional_save_path(tokens, &mut i),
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
            output = Some(PathBuf::from(out));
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
                    file = Some(PathBuf::from(positional));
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
                    file = Some(PathBuf::from(positional));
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
            cfg.target = RecordTargetArg::from_cli_str(val);
        } else if let Some(val) = tok.strip_prefix("--fps=") {
            cfg.fps = parse_record_fps(val)?;
        } else if let Some(val) = tok.strip_prefix("--codec=") {
            cfg.codec = RecordCodecArg::from_cli_str(val)?;
        } else if let Some(val) = tok.strip_prefix("--audio=") {
            apply_audio_spec(&mut cfg, val)?;
        } else if let Some(val) = tok.strip_prefix("--output=") {
            cfg.output = Some(PathBuf::from(val));
        } else {
            match tok {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--target" | "-t" => {
                    cfg.target = RecordTargetArg::from_cli_str(&take_required_value(tokens, &mut i, tok)?);
                }
                "--fps" | "-f" => {
                    cfg.fps = parse_record_fps(&take_required_value(tokens, &mut i, tok)?)?;
                }
                "--codec" | "-k" => {
                    cfg.codec = RecordCodecArg::from_cli_str(&take_required_value(tokens, &mut i, tok)?)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_subcommands_and_optional_save_paths() {
        let cmd = parse_cli_args(["region", "--annotate", "--copy", "--save", "--json"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Region(RegionArgs {
                annotate: true,
                ocr: false,
                qr: false,
                pin: false,
                copy: true,
                save: SaveTarget::DefaultDir,
                json: true,
                output_name: None,
                show_cursor: false,
                ocr_lang: None,
            })
        );

        let cmd = parse_cli_args(["region", "--ocr", "--json"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Region(RegionArgs {
                annotate: false,
                ocr: true,
                qr: false,
                pin: false,
                copy: false,
                save: SaveTarget::None,
                json: true,
                output_name: None,
                show_cursor: false,
                ocr_lang: None,
            })
        );

        let cmd = parse_cli_args(["region", "--pin", "--qr"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Region(RegionArgs {
                annotate: false,
                ocr: false,
                qr: true,
                pin: true,
                copy: false,
                save: SaveTarget::None,
                json: false,
                output_name: None,
                show_cursor: false,
                ocr_lang: None,
            })
        );

        let cmd = parse_cli_args(["screen", "--save", "/tmp/shot.png", "--copy"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Screen(ScreenArgs {
                qr: false,
                pin: false,
                copy: true,
                save: SaveTarget::Path(PathBuf::from("/tmp/shot.png")),
                json: false,
                output_name: None,
                show_cursor: false,
            })
        );

        let cmd = parse_cli_args(["screen", "--pin"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Screen(ScreenArgs {
                qr: false,
                pin: true,
                copy: false,
                save: SaveTarget::None,
                json: false,
                output_name: None,
                show_cursor: false,
            })
        );

        let cmd = parse_cli_args(["window", "--qr", "--json"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Window(WindowArgs {
                qr: true,
                pin: false,
                copy: false,
                save: SaveTarget::None,
                json: true,
                show_cursor: false,
            })
        );

        let cmd = parse_cli_args(["window"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Window(WindowArgs {
                qr: false,
                pin: false,
                copy: true,
                save: SaveTarget::DefaultDir,
                json: false,
                show_cursor: false,
            })
        );

        let cmd = parse_cli_args([
            "edit",
            "/tmp/in.png",
            "--output",
            "/tmp/out.png",
            "--pin",
            "--qr",
        ])
        .unwrap();
        assert_eq!(
            cmd,
            CliCommand::Edit(EditArgs {
                file: PathBuf::from("/tmp/in.png"),
                output: Some(PathBuf::from("/tmp/out.png")),
                copy: false,
                qr: true,
                pin: true,
                json: false,
            })
        );

        let cmd = parse_cli_args(["pin", "/tmp/ref.png", "--opacity", "0.75", "--scale=1.5", "--json"])
            .unwrap();
        assert_eq!(
            cmd,
            CliCommand::Pin(PinArgs {
                file: PathBuf::from("/tmp/ref.png"),
                opacity_milli: Some(750),
                scale_milli: Some(1500),
                json: true,
            })
        );

        assert_eq!(
            parse_cli_args(["--self-test"]).unwrap(),
            CliCommand::SelfTest { json: false }
        );
        assert!(parse_cli_args(["edit"]).is_err());
        assert!(parse_cli_args(["pin"]).is_err());
        assert!(parse_cli_args(["bogus"]).is_err());
    }
}
