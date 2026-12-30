//! Zero-dependency CLI parser and structured JSON output contract for `niridesk-capture`.
//!
//! Supported invocations:
//! - `niridesk-capture region [--annotate] [--ocr] [--qr] [--pin] [--copy] [--save [PATH]] [--no-copy-text] [--json] [--output <NAME>] [--cursor]`
//! - `niridesk-capture screen [--qr] [--pin] [--copy] [--save [PATH]] [--no-copy-text] [--json] [--output <NAME>] [--cursor]`
//! - `niridesk-capture window [--pick] [--qr] [--pin] [--copy] [--save [PATH]] [--no-copy-text] [--json] [--cursor]`
//! - `niridesk-capture edit <FILE> [--output <PATH>] [--copy] [--qr] [--pin] [--no-copy-text] [--json]`
//! - `niridesk-capture pin <FILE> [--opacity <0.25..=1.0>] [--scale <0.25..=4.0>] [--no-copy-text] [--json]`
//! - `niridesk-capture record [--target <TARGET>] [--fps <FPS>] [--codec <CODEC>] [--audio <SPEC>] [--output <PATH>] [--cursor|--no-cursor] [--check] [--json]`
//! - `niridesk-capture --self-test [--json]`
//!
//! Decomposed into:
//! - `mod.rs`: public CLI argument structs, JSON result schema, and help banner.
//! - `parser`: strict argument parser with empty/whitespace/control/Bidi value guards.
//! - `tests`: unit tests covering all subcommands and adversarial inputs.

mod parser;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::recorder::RecordArgs;

pub use parser::parse_cli_args;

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
    /// Automatic recognition results only. Image copying and JSON are independent.
    pub copy_text: bool,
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
    /// Automatic recognition results only. Image copying and JSON are independent.
    pub copy_text: bool,
    pub qr: bool,
    pub pin: bool,
    pub copy: bool,
    pub save: SaveTarget,
    pub json: bool,
    pub output_name: Option<String>,
    pub show_cursor: bool,
}

/// Options for the current window or a single explicitly picked window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowArgs {
    pub pick: bool,
    /// Optional launcher guard, never a way to choose a target by PID.
    pub exclude_pid: Option<u32>,
    /// Automatic recognition results only. Image copying and JSON are independent.
    pub copy_text: bool,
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
    /// Automatic recognition results only. Image copying and JSON are independent.
    pub copy_text: bool,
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
    /// Automatic recognition results only. Image copying and JSON are independent.
    pub copy_text: bool,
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
niridesk-capture — Screenshots, annotations, pinned images, OCR, QR codes and screen recording

USAGE:
  niridesk-capture region [--annotate] [--ocr] [--qr] [--pin] [--copy] [--save [PATH]] [--no-copy-text] [--json] [--output <NAME>] [--cursor] [--lang <SPEC>]
  niridesk-capture screen [--qr] [--pin] [--copy] [--save [PATH]] [--no-copy-text] [--json] [--output <NAME>] [--cursor]
  niridesk-capture window [--pick] [--qr] [--pin] [--copy] [--save [PATH]] [--no-copy-text] [--json] [--cursor]
  niridesk-capture edit <FILE> [--output <PATH>] [--copy] [--qr] [--pin] [--no-copy-text] [--json]
  niridesk-capture pin <FILE> [--opacity <0.25..=1.0>] [--scale <0.25..=4.0>] [--no-copy-text] [--json]
  niridesk-capture record [--target <TARGET>] [--fps <FPS>] [--codec <CODEC>] [--audio <SPEC>] [--output <PATH>] [--cursor|--no-cursor] [--check] [--json]
  niridesk-capture --self-test [--json]

FLAGS:
  --target <VAL>    screen, connector name, portal (picker), or focused (window picker)
  --fps <VAL>       Target recording frame rate (1..=240, default: 60)
  --codec <VAL>     Preferred codec (auto, av1, hevc or h264, default auto)
  --audio <SPEC>    Audio sources: none, desktop, mic, or both (default: desktop)
  --no-cursor       Hide hardware cursor during recording
  --check           Check encoder candidates and sharing support without recording
  --pick            Click one window, or press Escape to cancel. Default: copy and save
  --annotate        Open vector annotation & privacy redaction toolbar after selection
  --ocr             Run offline Tesseract OCR (chi_sim+eng -> eng fallback) and copy text by default
  --qr              Run offline QR/barcode scan (optional zbarimg) and copy text by default
  --no-copy-text    Skip automatic OCR/QR text copying, preserving PNG and JSON requests
  --pin             Pin the captured/edited image to a borderless floating sticker window
  --opacity <VAL>   Initial floating sticker opacity for 'pin' (0.25..=1.0 or 25%..=100%)
  --scale <VAL>     Initial floating sticker scale for 'pin' (0.25..=4.0 or 25%..=400%)
  --copy            Copy the PNG instead of automatically copying recognized text
  --save [PATH]     Save a PNG safely (defaults to the Pictures folder)
  --output <VAL>    Monitor (region/screen), image (edit), or new .mp4 file (record)
  --cursor          Composite hardware cursor onto captured frame
  --lang <SPEC>     Preferred Tesseract OCR language spec (default: auto chi_sim+eng)
  --json            Emit machine-readable JSON result to stdout
  --self-test       Run deterministic headless verification suite and exit
  -h, --help        Show this help text
  -V, --version     Show version
";
