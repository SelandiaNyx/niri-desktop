//! CLI error, output format, launch/color enums, `MonkeyCliArgs`, `CliCommand`, and `CliInvocation`.
//!
//! Pure data types shared across `cli::*` parsers; zero socket I/O.

use std::fmt;
use std::path::PathBuf;

use crate::completions::CompletionShell;
use niridesk_ipc::DaemonRequest;

/// Maximum characters emitted by [`sanitize_terminal_text`] to prevent terminal flooding.
const MAX_TERMINAL_DISPLAY_CHARS: usize = 4096;

/// Canonical 17 invisible Unicode format/Bidi controls (`niridesk_design::tokens`).
pub(crate) use niridesk_design::tokens::is_bidi_format_char;

/// Sanitize untrusted CLI/IPC/error text for single-line terminal output.
///
/// Control whitespace (`\r`, `\n`, `\t`, `\u{0085}`) is collapsed into a single ASCII space
/// **before** `char::is_control()` drops remaining C0/C1/DEL bytes (preventing token gluing while
/// neutralizing ESC/BEL/BS/NUL sequences), and all 17 canonical Bidi/BOM/ZWSP chars are stripped.
pub(crate) fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_TERMINAL_DISPLAY_CHARS.saturating_mul(4)));
    let mut count = 0usize;
    let mut prev_ctrl_ws = false;

    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | '\u{0085}') {
            if !prev_ctrl_ws && count < MAX_TERMINAL_DISPLAY_CHARS {
                out.push(' ');
                count += 1;
                prev_ctrl_ws = true;
            }
            continue;
        }
        prev_ctrl_ws = false;
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        if count >= MAX_TERMINAL_DISPLAY_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Validate a `--socket` path argument (non-empty, free of control/NUL/Bidi chars).
pub(super) fn validate_socket_path(val: &str) -> Result<PathBuf, CliParseError> {
    if val.is_empty() || val.chars().any(|c| c.is_control() || is_bidi_format_char(c)) {
        return Err(CliParseError::InvalidArgument {
            command: "--socket".to_string(),
            reason: "socket path must be non-empty without control or Bidi characters".to_string(),
        });
    }
    Ok(PathBuf::from(val))
}

/// CLI argument parsing errors (Display output is always sanitized for terminal safety).
#[derive(Debug, PartialEq, Eq)]
pub enum CliParseError {
    MissingCommand,
    UnknownCommand(String),
    InvalidArgument { command: String, reason: String },
}

impl fmt::Display for CliParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCommand => f.write_str(
                "missing subcommand (expected e.g. launcher, windows, commands, clipboard, clipboard-clear, quick, ai, studio, notifications, notifications-clear, dnd, theme-toggle, night-light-toggle, mode, power, surface, bar-toggle, dock-edge, rail-style, locale, record, ocr, osd, volume, brightness, media, perf-cycle, perf-set, perf-toggle-auto, perf-restore-auto, perf-status, idle-toggle, wallpaper, reload, theme-reload, lock, launch, color-pick, status, ping, events, doctor, monkey, completions)",
            ),
            Self::UnknownCommand(cmd) => {
                write!(f, "unknown subcommand '{}'", sanitize_terminal_text(cmd))
            }
            Self::InvalidArgument { command, reason }
                if command == "cast" && reason == "cast-target-required" =>
            {
                f.write_str(niridesk_design::tr(crate::resolve_active_cli_locale(),
                    "请明确指定窗口编号或显示器。更改会影响全部动态共享。",
                    "Specify a window ID or display. This changes all dynamic streams."))
            }
            Self::InvalidArgument { command, reason } => write!(
                f,
                "invalid argument for '{}': {}",
                sanitize_terminal_text(command),
                sanitize_terminal_text(reason)
            ),
        }
    }
}

impl std::error::Error for CliParseError {}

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
    /// Studio pins the chosen parent before asking a v2 controller to export.
    pub bundle_parent: Option<(u64, u64)>,
    pub include_journal: bool,
    pub journal_lines: usize,
}

impl Default for DoctorCliArgs {
    fn default() -> Self {
        Self {
            bundle_path: None,
            bundle_parent: None,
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
    /// Request an absolute level (`1..=100`) on the selected display.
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
    /// Read-only diagnostics and optional summary-only `.tar.gz` support bundle export.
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
