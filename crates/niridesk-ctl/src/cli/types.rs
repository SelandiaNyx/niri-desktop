//! CLI error, output format, launch/color enums, `MonkeyCliArgs`, `CliCommand`, and `CliInvocation`.
//!
//! Pure data types shared across `cli::*` parsers; zero socket I/O.

use std::path::PathBuf;

use crate::completions::CompletionShell;
use niridesk_ipc::DaemonRequest;
use thiserror::Error;

/// CLI argument parsing errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CliParseError {
    #[error(
        "missing subcommand (expected e.g. launcher, windows, commands, clipboard, clipboard-clear, quick, ai, studio, notifications, notifications-clear, dnd, theme-toggle, night-light-toggle, mode, power, surface, bar-toggle, dock-edge, rail-style, locale, record, ocr, osd, volume, brightness, media, perf-cycle, perf-set, perf-toggle-auto, perf-restore-auto, perf-status, idle-toggle, wallpaper, reload, theme-reload, lock, launch, color-pick, status, ping, events, doctor, monkey, completions)"
    )]
    MissingCommand,

    #[error("unknown subcommand '{0}'")]
    UnknownCommand(String),

    #[error("invalid argument for '{command}': {reason}")]
    InvalidArgument { command: String, reason: String },
}

/// Output formatting mode for CLI responses and status commands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OutputFormat {
    #[default]
    Human,
    Json,
}

/// Native zero-Python application launcher categories (`niridesk-ctl launch <category>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchCategory {
    Terminal,
    Files,
    Browser,
    Editor,
    Input,
}

impl LaunchCategory {
    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Files => "files",
            Self::Browser => "browser",
            Self::Editor => "editor",
            Self::Input => "input",
        }
    }
}

/// Color formatting target for `niridesk-ctl color-pick`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

impl ColorFormat {
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hex" | "#rrggbb" => Some(Self::Hex),
            "rgb" => Some(Self::Rgb),
            "hsl" => Some(Self::Hsl),
            _ => None,
        }
    }
}

/// CLI options for `niridesk-ctl monkey`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonkeyCliArgs {
    pub seed: u64,
    pub rounds: u32,
    pub report_path: Option<PathBuf>,
    pub dbus_address: Option<String>,
    pub wayland_input: bool,
    pub jitter_max_ms: u64,
    pub warmup_ops: u32,
}

impl Default for MonkeyCliArgs {
    fn default() -> Self {
        Self {
            seed: 0x5E1A_4D1A_2026_0100,
            rounds: 1,
            report_path: None,
            dbus_address: None,
            wayland_input: false,
            jitter_max_ms: 8,
            warmup_ops: 50,
        }
    }
}

/// CLI options for `niridesk-ctl doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCliArgs {
    pub bundle_path: Option<PathBuf>,
    pub include_journal: bool,
    pub journal_lines: usize,
}

impl Default for DoctorCliArgs {
    fn default() -> Self {
        Self {
            bundle_path: None,
            include_journal: true,
            journal_lines: 120,
        }
    }
}

/// Parsed top-level action for `niridesk-ctl`.
#[derive(Debug, Clone, PartialEq)]
pub enum CliCommand {
    Help,
    Version,
    /// Direct single-shot RPC call to `niridesk-shell`.
    Rpc(DaemonRequest),
    /// Set absolute audio sink volume (`0..=150`) computed against current snapshot.
    VolumeSet { percent: u16 },
    /// Set absolute display brightness (`0..=100`) computed against current snapshot.
    BrightnessSet { percent: u8 },
    /// Query and display current 4-stage performance profile & auto-game state.
    PerfStatus,
    /// Query and display current hardware screen-recording status (`record status`).
    RecordStatus,
    /// Query and display current active Niri screencast status (`cast status`).
    CastStatus,
    /// Toggle UI language (`zh_CN` <-> `en_US`) computed against current daemon snapshot.
    LocaleToggle,
    /// Lock session via daemon RPC with direct `execvp("niridesk-lock")` fallback if unreachable.
    Lock,
    /// Fast direct `execvp` application launcher without spawning Python.
    Launch {
        category: LaunchCategory,
        extra_args: Vec<String>,
    },
    /// Native Niri pixel picker (`niri msg --json pick-color`) + clipboard + swatch OSD.
    ColorPick { format: Option<ColorFormat> },
    /// Live `DaemonEvent` stream watcher (`SubscribeEvents`).
    Events { limit: Option<usize> },
    /// Generate native shell completion script for `bash`, `fish`, or `zsh`.
    Completions(CompletionShell),
    /// Read-only diagnostics and optional zero-PII `.tar.gz` support bundle export.
    Doctor(DoctorCliArgs),
    /// 5-stage deterministic Chaos Monkey stress & leak verification suite.
    Monkey(MonkeyCliArgs),
}

/// Full parsed CLI invocation including global transport/output flags.
#[derive(Debug, Clone, PartialEq)]
pub struct CliInvocation {
    pub socket_path: Option<PathBuf>,
    pub format: OutputFormat,
    pub command: CliCommand,
}
