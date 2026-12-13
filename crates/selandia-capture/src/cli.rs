//! Zero-dependency CLI parser and structured JSON output contract for `selandia-capture`.
//!
//! Supported invocations:
//! - `selandia-capture region [--annotate] [--ocr] [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor]`
//! - `selandia-capture screen [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor]`
//! - `selandia-capture window [--copy] [--save [PATH]] [--json] [--cursor]`
//! - `selandia-capture edit <FILE> [--output <PATH>] [--copy] [--json]`
//! - `selandia-capture --self-test [--json]`

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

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

/// Options for interactive `selandia-capture region`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionArgs {
    pub annotate: bool,
    pub ocr: bool,
    pub copy: bool,
    pub save: SaveTarget,
    pub json: bool,
    pub output_name: Option<String>,
    pub show_cursor: bool,
    pub ocr_lang: Option<String>,
}

/// Options for non-interactive `selandia-capture screen`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenArgs {
    pub copy: bool,
    pub save: SaveTarget,
    pub json: bool,
    pub output_name: Option<String>,
    pub show_cursor: bool,
}

/// Options for focused-window `selandia-capture window`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowArgs {
    pub copy: bool,
    pub save: SaveTarget,
    pub json: bool,
    pub show_cursor: bool,
}

/// Options for standalone image annotation `selandia-capture edit <FILE>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditArgs {
    pub file: PathBuf,
    pub output: Option<PathBuf>,
    pub copy: bool,
    pub json: bool,
}

/// Parsed top-level CLI command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Region(RegionArgs),
    Screen(ScreenArgs),
    Window(WindowArgs),
    Edit(EditArgs),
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
            annotations_count: 0,
            cancelled: true,
        }
    }
}

/// Usage banner shown for `--help` / `-h`.
pub const CLI_HELP_TEXT: &str = "\
selandia-capture — Pure-Rust Wayland screenshot, magnetic snap, annotation & OCR suite

USAGE:
  selandia-capture region [--annotate] [--ocr] [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor] [--lang <SPEC>]
  selandia-capture screen [--copy] [--save [PATH]] [--json] [--output <NAME>] [--cursor]
  selandia-capture window [--copy] [--save [PATH]] [--json] [--cursor]
  selandia-capture edit <FILE> [--output <PATH>] [--copy] [--json]
  selandia-capture --self-test [--json]

FLAGS:
  --annotate        Open vector annotation & privacy redaction toolbar after selection
  --ocr             Run offline Tesseract OCR (chi_sim+eng -> eng fallback) and copy text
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
        other => Err(CaptureError::Cli(format!(
            "unknown subcommand '{other}' (expected region, screen, window, edit, or --self-test)"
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

    // Default behavior when neither --copy, --save, nor --ocr was explicitly passed:
    // save to default screenshots directory and copy image to clipboard.
    let (copy, save) = if !copy_explicit && !save.is_enabled() && !ocr {
        (true, SaveTarget::DefaultDir)
    } else {
        (copy_explicit, save)
    };

    Ok(CliCommand::Region(RegionArgs {
        annotate,
        ocr,
        copy,
        save,
        json,
        output_name,
        show_cursor,
        ocr_lang,
    }))
}

fn parse_screen_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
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

    let (copy, save) = if !copy_explicit && !save.is_enabled() {
        (true, SaveTarget::DefaultDir)
    } else {
        (copy_explicit, save)
    };

    Ok(CliCommand::Screen(ScreenArgs {
        copy,
        save,
        json,
        output_name,
        show_cursor,
    }))
}

fn parse_window_args(tokens: &[String]) -> Result<CliCommand, CaptureError> {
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

    let (copy, save) = if !copy_explicit && !save.is_enabled() {
        (true, SaveTarget::DefaultDir)
    } else {
        (copy_explicit, save)
    };

    Ok(CliCommand::Window(WindowArgs {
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
        json,
    }))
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
                copy: false,
                save: SaveTarget::None,
                json: true,
                output_name: None,
                show_cursor: false,
                ocr_lang: None,
            })
        );

        let cmd = parse_cli_args(["screen", "--save", "/tmp/shot.png", "--copy"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Screen(ScreenArgs {
                copy: true,
                save: SaveTarget::Path(PathBuf::from("/tmp/shot.png")),
                json: false,
                output_name: None,
                show_cursor: false,
            })
        );

        let cmd = parse_cli_args(["window"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Window(WindowArgs {
                copy: true,
                save: SaveTarget::DefaultDir,
                json: false,
                show_cursor: false,
            })
        );

        let cmd = parse_cli_args(["edit", "/tmp/in.png", "--output", "/tmp/out.png"]).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Edit(EditArgs {
                file: PathBuf::from("/tmp/in.png"),
                output: Some(PathBuf::from("/tmp/out.png")),
                copy: false,
                json: false,
            })
        );

        assert_eq!(
            parse_cli_args(["--self-test"]).unwrap(),
            CliCommand::SelfTest { json: false }
        );
        assert!(parse_cli_args(["edit"]).is_err());
        assert!(parse_cli_args(["bogus"]).is_err());
    }
}
