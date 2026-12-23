//! Command-line parser for `niridesk-ctl` supporting all v2 protocol commands,
//! the `home` overview + 10 `StudioTab` domains, and 100% drop-in compatibility aliases from `niri/scripts/desktop` and `binds/*.kdl`.

use std::path::PathBuf;

use niridesk_design::{CornerProfile, EyeCareMode, find_preset};
use niridesk_ipc::{
    DaemonRequest, DockEdge, MediaCommand, MonkeyAction, OsdPayload, PerfMode, ShellSurface,
    StudioTab, SurfaceAction, UiLocale, is_valid_studio_card_id,
};
use thiserror::Error;

use crate::completions::CompletionShell;

/// CLI argument parsing errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CliParseError {
    #[error(
        "missing subcommand (expected e.g. launcher, windows, commands, clipboard, clipboard-clear, quick, ai, studio, notifications, notifications-clear, dnd, theme-toggle, night-light-toggle, mode, power, surface, bar-toggle, dock-edge, rail-style, locale, record, ocr, osd, volume, brightness, media, perf-cycle, perf-set, perf-toggle-auto, perf-restore-auto, perf-status, idle-toggle, wallpaper, reload, theme-reload, lock, launch, color-pick, status, ping, events, monkey, completions)"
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

/// Map the `home` overview slug, canonical 10-domain Studio slugs, Wave 3 6-domain aliases, and all
/// 25+ legacy `niri/scripts/desktop` page slugs to one of the 11 [`StudioTab`] pages.
pub fn resolve_studio_tab_alias(raw: &str) -> Option<StudioTab> {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(tab) = StudioTab::from_slug(&normalized) {
        return Some(tab);
    }
    match normalized.as_str() {
        "preferences" => Some(StudioTab::Appearance),
        "power-settings" => Some(StudioTab::PerformanceGaming),
        "time" | "calendar" => Some(StudioTab::NotificationsKeybinds),
        _ => None,
    }
}

/// Top-level direct Studio tab aliases accepted as first-class subcommands
/// (e.g. `niridesk-ctl appearance`, `niridesk-ctl wallpapers`, `niridesk-ctl storage-services`).
///
/// Note: `notifications`, `ai`, `ocr`, and `wallpaper` are dedicated first-class shell actions
/// at the top level (`Mod+N`, `Mod+A`, `Mod+Shift+O`, `Mod+Ctrl+T`) and map to Studio tabs when
/// passed as arguments to `niridesk-ctl studio <tab>`.
fn parse_direct_studio_subcommand(cmd: &str) -> Option<StudioTab> {
    match cmd {
        // Studio `Home` overview dashboard (`start` is deliberately NOT a top-level alias here
        // because it is too generic as a shell verb; it still resolves via `studio start`).
        "home"
        | "overview"
        | "dashboard"
        // Canonical 10-domain Studio slugs
        | "appearance"
        | "wallpapers"
        | "display-input"
        | "display_input"
        | "audio-capture"
        | "audio_capture"
        | "network-remote"
        | "network_remote"
        | "performance-gaming"
        | "performance_gaming"
        | "storage-services"
        | "storage_services"
        | "packages-security"
        | "packages_security"
        | "notifications-keybinds"
        | "notifications_keybinds"
        | "configs-audit"
        | "configs_audit"
        // Legacy Wave 3 6-domain slugs
        | "visual-themes"
        | "visual_themes"
        | "display-layout"
        | "display_layout"
        | "audio-streams"
        | "audio_streams"
        | "network-bluetooth"
        | "network_bluetooth"
        | "performance-hardware"
        | "performance_hardware"
        | "keybinds-config"
        | "keybinds_config"
        // All legacy page subcommand aliases
        | "displays"
        | "input"
        | "desktop"
        | "applications"
        | "sound"
        | "capture"
        | "network"
        | "bluetooth"
        | "remote"
        | "performance"
        | "gaming"
        | "hardware"
        | "monitor"
        | "power-settings"
        | "storage"
        | "services"
        | "logs"
        | "packages"
        | "virtualization"
        | "security"
        | "notification-rules"
        | "shortcuts"
        | "startup"
        | "configs"
        | "config"
        | "backup"
        | "system"
        | "audit"
        | "health"
        | "preferences"
        | "language"
        | "time"
        | "calendar" => resolve_studio_tab_alias(cmd),
        _ => None,
    }
}

/// Parse CLI arguments (excluding `argv[0]`) into a full [`CliInvocation`].
pub fn parse_cli<I, S>(args: I) -> Result<CliInvocation, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let raw_tokens: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();

    // Extract global options (`--json`/`-j`, `--socket <path>`, `--socket=<path>`) before or after subcommand,
    // stopping global extraction once `--` is encountered.
    let mut format = OutputFormat::Human;
    let mut socket_path: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::with_capacity(raw_tokens.len());
    let mut idx = 0usize;
    let mut after_double_dash = false;

    while idx < raw_tokens.len() {
        let tok = &raw_tokens[idx];
        if after_double_dash {
            positional.push(tok.clone());
            idx += 1;
            continue;
        }
        match tok.as_str() {
            "--" => {
                after_double_dash = true;
                positional.push(tok.clone());
                idx += 1;
            }
            "--json" | "-j" => {
                format = OutputFormat::Json;
                idx += 1;
            }
            "--socket" | "-s" => {
                let Some(val) = raw_tokens.get(idx + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: "--socket".to_string(),
                        reason: "missing socket path".to_string(),
                    });
                };
                socket_path = Some(PathBuf::from(val));
                idx += 2;
            }
            _ if tok.starts_with("--socket=") => {
                let val = &tok["--socket=".len()..];
                if val.is_empty() {
                    return Err(CliParseError::InvalidArgument {
                        command: "--socket".to_string(),
                        reason: "empty socket path".to_string(),
                    });
                }
                socket_path = Some(PathBuf::from(val));
                idx += 1;
            }
            _ => {
                positional.push(tok.clone());
                idx += 1;
            }
        }
    }

    let Some((cmd, rest)) = positional.split_first() else {
        return Err(CliParseError::MissingCommand);
    };

    if matches!(cmd.as_str(), "-h" | "--help" | "help") {
        return Ok(CliInvocation {
            socket_path,
            format,
            command: CliCommand::Help,
        });
    }
    if matches!(cmd.as_str(), "-V" | "--version" | "version") {
        return Ok(CliInvocation {
            socket_path,
            format,
            command: CliCommand::Version,
        });
    }

    let command = parse_subcommand(cmd, rest)?;
    Ok(CliInvocation {
        socket_path,
        format,
        command,
    })
}

/// Parse CLI argument tokens (excluding `argv[0]`) directly into a [`DaemonRequest`].
///
/// Subcommands that map 1:1 to a daemon RPC return that `DaemonRequest`; `lock` returns
/// `DaemonRequest::LockSession`, `perf-status` and `record status` return
/// `DaemonRequest::GetStateSnapshot`, and `locale toggle` returns `DaemonRequest::SetLocale`
/// toggled against `UiLocale::from_env()`.
pub fn parse_cli_request<I, S>(args: I) -> Result<DaemonRequest, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let invocation = parse_cli(args)?;
    match invocation.command {
        CliCommand::Rpc(req) => Ok(req),
        CliCommand::Lock => Ok(DaemonRequest::LockSession),
        CliCommand::PerfStatus | CliCommand::RecordStatus | CliCommand::CastStatus => {
            Ok(DaemonRequest::GetStateSnapshot)
        }
        CliCommand::LocaleToggle => Ok(DaemonRequest::SetLocale {
            locale: UiLocale::from_env().toggle(),
        }),
        CliCommand::VolumeSet { percent } => Ok(DaemonRequest::VolumeSet { percent }),
        CliCommand::BrightnessSet { percent } => Ok(DaemonRequest::BrightnessSet { percent }),
        CliCommand::Events { .. } => Ok(DaemonRequest::SubscribeEvents),
        CliCommand::Launch { category, .. } => Err(CliParseError::InvalidArgument {
            command: "launch".to_string(),
            reason: format!(
                "local execvp target '{}' is executed directly without daemon RPC",
                category.as_slug()
            ),
        }),
        CliCommand::ColorPick { .. } => Err(CliParseError::InvalidArgument {
            command: "color-pick".to_string(),
            reason: "color-pick orchestrates niri pick-color + clipboard + OSD".to_string(),
        }),
        CliCommand::Completions(_) => Err(CliParseError::InvalidArgument {
            command: "completions".to_string(),
            reason: "completions generates a local shell script without daemon RPC".to_string(),
        }),
        CliCommand::Monkey(_) => Err(CliParseError::InvalidArgument {
            command: "monkey".to_string(),
            reason: "monkey runs a multi-stage RPC & D-Bus test harness".to_string(),
        }),
        CliCommand::Help | CliCommand::Version => Err(CliParseError::InvalidArgument {
            command: "help".to_string(),
            reason: "meta flag does not produce a daemon RPC".to_string(),
        }),
    }
}

fn parse_surface_action_flag(
    cmd: &str,
    rest: &[String],
) -> Result<Option<SurfaceAction>, CliParseError> {
    if rest.len() > 1 {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("unexpected trailing argument '{}'", rest[1]),
        });
    }
    let Some(first) = rest.first().map(String::as_str) else {
        return Ok(None);
    };
    match first {
        "toggle" | "--toggle" => Ok(Some(SurfaceAction::Toggle)),
        "open" | "--open" => Ok(Some(SurfaceAction::Open)),
        "close" | "--close" => Ok(Some(SurfaceAction::Close)),
        other => Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("expected optional open|close|toggle, got '{other}'"),
        }),
    }
}

fn wrap_surface_or_default(
    cmd: &str,
    rest: &[String],
    surface: ShellSurface,
    default_req: DaemonRequest,
) -> Result<CliCommand, CliParseError> {
    match parse_surface_action_flag(cmd, rest)? {
        None => Ok(CliCommand::Rpc(default_req)),
        Some(action) => Ok(CliCommand::Rpc(DaemonRequest::Surface { surface, action })),
    }
}

fn parse_studio_command(
    cmd: &str,
    preset_tab: Option<StudioTab>,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    let mut tab = preset_tab;
    let mut card_id: Option<String> = None;
    let mut action: Option<SurfaceAction> = None;
    let mut i = 0usize;

    while i < rest.len() {
        let tok = rest[i].as_str();
        match tok {
            "--card" | "-c" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing card ID after --card".to_string(),
                    });
                };
                if !is_valid_studio_card_id(val) {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "invalid card ID '{val}' (expected ^[a-z0-9_-]{{1,64}}$)"
                        ),
                    });
                }
                card_id = Some(val.clone());
                i += 2;
            }
            _ if tok.starts_with("--card=") => {
                let val = &tok["--card=".len()..];
                if !is_valid_studio_card_id(val) {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "invalid card ID '{val}' (expected ^[a-z0-9_-]{{1,64}}$)"
                        ),
                    });
                }
                card_id = Some(val.to_string());
                i += 1;
            }
            "--tab" | "-t" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing tab slug after --tab".to_string(),
                    });
                };
                let parsed_tab = resolve_studio_tab_alias(val).ok_or_else(|| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unknown studio tab '{val}'"),
                    }
                })?;
                if tab.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "duplicate studio tab argument".to_string(),
                    });
                }
                tab = Some(parsed_tab);
                i += 2;
            }
            _ if tok.starts_with("--tab=") => {
                let val = &tok["--tab=".len()..];
                let parsed_tab = resolve_studio_tab_alias(val).ok_or_else(|| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unknown studio tab '{val}'"),
                    }
                })?;
                if tab.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "duplicate studio tab argument".to_string(),
                    });
                }
                tab = Some(parsed_tab);
                i += 1;
            }
            "toggle" | "--toggle" => {
                if action.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected duplicate surface action '{tok}'"),
                    });
                }
                action = Some(SurfaceAction::Toggle);
                i += 1;
            }
            "open" | "--open" => {
                if action.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected duplicate surface action '{tok}'"),
                    });
                }
                action = Some(SurfaceAction::Open);
                i += 1;
            }
            "close" | "--close" => {
                if action.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected duplicate surface action '{tok}'"),
                    });
                }
                action = Some(SurfaceAction::Close);
                i += 1;
            }
            other if other.starts_with('-') => {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unknown studio option '{other}'"),
                });
            }
            raw => {
                if tab.is_none() {
                    let parsed_tab = resolve_studio_tab_alias(raw).ok_or_else(|| {
                        CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unknown studio tab '{raw}'"),
                        }
                    })?;
                    tab = Some(parsed_tab);
                    i += 1;
                } else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected trailing argument '{raw}'"),
                    });
                }
            }
        }
    }

    if let Some(cid) = card_id {
        if matches!(action, Some(SurfaceAction::Close | SurfaceAction::Toggle)) {
            return Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "--card cannot be combined with close or toggle".to_string(),
            });
        }
        let Some(target_tab) = tab else {
            return Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "--card requires a Studio <tab> (e.g. studio performance-gaming --card perf-scx-silicon)".to_string(),
            });
        };
        return Ok(CliCommand::Rpc(DaemonRequest::OpenStudioCard {
            tab: target_tab,
            card_id: cid,
        }));
    }

    match action {
        None => Ok(CliCommand::Rpc(DaemonRequest::Studio(tab))),
        Some(act) => Ok(CliCommand::Rpc(DaemonRequest::Surface {
            surface: ShellSurface::Studio(tab),
            action: act,
        })),
    }
}

fn ensure_no_extra_args(cmd: &str, trailing: &[String]) -> Result<(), CliParseError> {
    if let Some(extra) = trailing.first() {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("unexpected trailing argument '{extra}'"),
        });
    }
    Ok(())
}

fn parse_step_i16(cmd: &str, raw: Option<&String>, default: i16) -> Result<i16, CliParseError> {
    let Some(token) = raw else {
        return Ok(default);
    };
    let trimmed = token.trim().trim_end_matches('%').trim_start_matches('+');
    let step = trimmed.parse::<i16>().map_err(|_| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid step '{token}' (expected positive integer 1..=100)"),
    })?;
    if !(1..=100).contains(&step) {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("step {step} out of range 1..=100"),
        });
    }
    Ok(step)
}

fn parse_bool_token(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" | "enabled" | "active" | "muted" => Some(true),
        "0" | "false" | "off" | "no" | "disabled" | "inactive" | "unmuted" => Some(false),
        _ => None,
    }
}

fn parse_osd_command(cmd: &str, rest: &[String]) -> Result<OsdPayload, CliParseError> {
    let Some((kind, args)) = rest.split_first() else {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "missing OSD kind (expected volume|mic|brightness|perf|idle|dnd|wallpaper|media|custom)".to_string(),
        });
    };

    match kind.to_ascii_lowercase().as_str() {
        "volume" | "vol" => {
            let mut percent: u16 = 65;
            let mut muted = false;
            let mut device_label: Option<String> = None;
            let mut i = 0usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--muted" | "muted" | "mute" => {
                        muted = true;
                        i += 1;
                    }
                    "--unmuted" | "unmuted" => {
                        muted = false;
                        i += 1;
                    }
                    "--device" => {
                        let Some(dev) = args.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing value after --device".to_string(),
                            });
                        };
                        device_label = Some(dev.clone());
                        i += 2;
                    }
                    raw => {
                        let cleaned = raw.trim_end_matches('%');
                        percent = cleaned.parse::<u16>().map_err(|_| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("invalid volume percent '{raw}'"),
                            }
                        })?;
                        if percent > 150 {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("volume percent {percent} exceeds 150% limit"),
                            });
                        }
                        i += 1;
                    }
                }
            }
            Ok(OsdPayload::Volume {
                percent,
                muted,
                device_label,
            })
        }
        "mic" | "mic-mute" => {
            let muted = match args.first() {
                None => true,
                Some(tok) => parse_bool_token(tok).ok_or_else(|| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid mic mute state '{tok}'"),
                })?,
            };
            Ok(OsdPayload::MicMute { muted })
        }
        "brightness" | "backlight" => {
            let mut percent: u8 = 100;
            let mut output_name: Option<String> = None;
            let mut i = 0usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--output" => {
                        let Some(out) = args.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing output name after --output".to_string(),
                            });
                        };
                        output_name = Some(out.clone());
                        i += 2;
                    }
                    raw => {
                        let cleaned = raw.trim_end_matches('%');
                        percent = cleaned.parse::<u8>().map_err(|_| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("invalid brightness percent '{raw}'"),
                            }
                        })?;
                        if percent > 100 {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("brightness percent {percent} exceeds 100%"),
                            });
                        }
                        i += 1;
                    }
                }
            }
            Ok(OsdPayload::Brightness {
                percent,
                output_name,
            })
        }
        "perf" | "performance" => {
            let mode = match args.first() {
                None => PerfMode::Balanced,
                Some(raw) => PerfMode::from_slug(raw).ok_or_else(|| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unknown perf mode '{raw}'"),
                    }
                })?,
            };
            let auto_enabled = args.iter().skip(1).any(|a| a == "--auto" || a == "auto");
            Ok(OsdPayload::PerformanceMode { mode, auto_enabled })
        }
        "idle" | "awake" => {
            let active = match args.first() {
                None => true,
                Some(tok) => parse_bool_token(tok).ok_or_else(|| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid idle state '{tok}'"),
                })?,
            };
            Ok(OsdPayload::IdleInhibit { active })
        }
        "dnd" => {
            let enabled = match args.first() {
                None => true,
                Some(tok) => parse_bool_token(tok).ok_or_else(|| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid dnd state '{tok}'"),
                })?,
            };
            Ok(OsdPayload::DoNotDisturb { enabled })
        }
        "wallpaper" => {
            let path = args.first().ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "missing wallpaper path for 'osd wallpaper <path>'".to_string(),
            })?;
            Ok(OsdPayload::WallpaperChanged { path: path.clone() })
        }
        "media" => {
            let title = args
                .first()
                .cloned()
                .unwrap_or_else(|| "Media Playback".to_string());
            let artist = args
                .get(1)
                .filter(|s| !s.starts_with("--"))
                .cloned()
                .unwrap_or_default();
            let playing = !args.iter().any(|s| s == "--paused" || s == "paused");
            Ok(OsdPayload::MediaPlayback {
                title,
                artist,
                playing,
            })
        }
        "custom" => {
            let mut icon = "dialog-information-symbolic".to_string();
            let mut label: Option<String> = None;
            let mut progress: Option<f32> = None;
            let mut i = 0usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--icon" => {
                        let Some(val) = args.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing value after --icon".to_string(),
                            });
                        };
                        icon = val.clone();
                        i += 2;
                    }
                    "--progress" => {
                        let Some(val) = args.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing value after --progress".to_string(),
                            });
                        };
                        let parsed = val.parse::<f32>().map_err(|_| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("invalid progress float '{val}'"),
                            }
                        })?;
                        progress = Some(parsed.clamp(0.0, 1.0));
                        i += 2;
                    }
                    text => {
                        label = Some(text.to_string());
                        i += 1;
                    }
                }
            }
            Ok(OsdPayload::Custom {
                icon,
                label: label.unwrap_or_else(|| "NiriDesk".to_string()),
                progress,
            })
        }
        other_kind => {
            // Concise `niridesk-ctl osd <kind/icon> <value>` fallback into `OsdPayload::Custom`.
            let Some(val) = args.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unknown OSD kind '{other_kind}'"),
                });
            };
            let progress = args
                .get(1)
                .and_then(|p| p.parse::<f32>().ok())
                .map(|p| p.clamp(0.0, 1.0));
            Ok(OsdPayload::Custom {
                icon: other_kind.to_string(),
                label: val.clone(),
                progress,
            })
        }
    }
}

fn parse_ratio_in_range(
    cmd: &str,
    flag: &str,
    raw: &str,
    min: f32,
    max: f32,
) -> Result<f32, CliParseError> {
    let trimmed = raw.trim();
    let value = if let Some(pct_str) = trimmed.strip_suffix('%') {
        let pct = pct_str.trim().parse::<f32>().map_err(|_| {
            CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("invalid {flag} percentage '{raw}'"),
            }
        })?;
        pct / 100.0
    } else {
        trimmed
            .parse::<f32>()
            .map_err(|_| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("invalid {flag} float '{raw}'"),
            })?
    };

    if !value.is_finite() || value < min - 1e-5 || value > max + 1e-5 {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("{flag} value '{raw}' out of range {min:.2}..={max:.2}"),
        });
    }
    Ok(value.clamp(min, max))
}

fn parse_dock_edge_arg(cmd: &str, flag: &str, raw: &str) -> Result<DockEdge, CliParseError> {
    DockEdge::from_slug(raw).ok_or_else(|| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid {flag} '{raw}' (expected left|right|top|bottom)"),
    })
}

fn parse_eye_care_arg(cmd: &str, raw: &str) -> Result<String, CliParseError> {
    EyeCareMode::from_slug(raw)
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("invalid --eye-care '{raw}' (expected standard|comfort|night_warm)"),
        })
}

fn parse_corner_profile_arg(cmd: &str, raw: &str) -> Result<String, CliParseError> {
    CornerProfile::from_slug(raw)
        .map(|p| p.as_str().to_string())
        .ok_or_else(|| CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!(
                "invalid --corner '{raw}' (expected architectural_crisp|soft_tactile|technical_chamfer)"
            ),
        })
}

fn parse_locale_strict(cmd: &str, flag: &str, raw: &str) -> Result<UiLocale, CliParseError> {
    UiLocale::try_from_code(raw).ok_or_else(|| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid {flag} '{raw}' (expected zh_CN|en_US)"),
    })
}

fn parse_theme_reload(cmd: &str, rest: &[String]) -> Result<DaemonRequest, CliParseError> {
    let mut preset: Option<String> = None;
    let mut dark: Option<bool> = None;
    let mut eye_care: Option<String> = None;
    let mut corner_profile: Option<String> = None;
    let mut rail_edge: Option<DockEdge> = None;
    let mut locale: Option<UiLocale> = None;
    let mut opacity_override: Option<f32> = None;
    let mut font_scale: Option<f32> = None;
    let mut reduced_motion: Option<bool> = None;
    let mut clear_opacity_override = false;
    let mut positional_idx = 0usize;
    let mut i = 0usize;

    while i < rest.len() {
        let tok = rest[i].as_str();
        match tok {
            "--dark" => {
                dark = Some(true);
                i += 1;
            }
            "--light" => {
                dark = Some(false);
                i += 1;
            }
            "--preset" | "-p" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing preset ID after --preset".to_string(),
                    });
                };
                preset = Some(normalize_preset_id(val));
                i += 2;
            }
            _ if tok.starts_with("--preset=") => {
                let val = &tok["--preset=".len()..];
                if val.is_empty() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "empty preset ID in --preset=".to_string(),
                    });
                }
                preset = Some(normalize_preset_id(val));
                i += 1;
            }
            "--edge" | "--rail-edge" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("missing edge after {tok} (expected left|right|top|bottom)"),
                    });
                };
                rail_edge = Some(parse_dock_edge_arg(cmd, tok, val)?);
                i += 2;
            }
            _ if tok.starts_with("--edge=") => {
                rail_edge = Some(parse_dock_edge_arg(cmd, "--edge", &tok["--edge=".len()..])?);
                i += 1;
            }
            _ if tok.starts_with("--rail-edge=") => {
                rail_edge = Some(parse_dock_edge_arg(
                    cmd,
                    "--rail-edge",
                    &tok["--rail-edge=".len()..],
                )?);
                i += 1;
            }
            "--eye-care" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing mode after --eye-care (expected standard|comfort|night_warm)"
                            .to_string(),
                    });
                };
                eye_care = Some(parse_eye_care_arg(cmd, val)?);
                i += 2;
            }
            _ if tok.starts_with("--eye-care=") => {
                eye_care = Some(parse_eye_care_arg(cmd, &tok["--eye-care=".len()..])?);
                i += 1;
            }
            "--corner" | "--corner-profile" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "missing profile after {tok} (expected architectural_crisp|soft_tactile|technical_chamfer)"
                        ),
                    });
                };
                corner_profile = Some(parse_corner_profile_arg(cmd, val)?);
                i += 2;
            }
            _ if tok.starts_with("--corner=") => {
                corner_profile = Some(parse_corner_profile_arg(cmd, &tok["--corner=".len()..])?);
                i += 1;
            }
            _ if tok.starts_with("--corner-profile=") => {
                corner_profile = Some(parse_corner_profile_arg(
                    cmd,
                    &tok["--corner-profile=".len()..],
                )?);
                i += 1;
            }
            "--locale" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing locale after --locale (expected zh_CN|en_US)".to_string(),
                    });
                };
                locale = Some(parse_locale_strict(cmd, "--locale", val)?);
                i += 2;
            }
            _ if tok.starts_with("--locale=") => {
                locale = Some(parse_locale_strict(
                    cmd,
                    "--locale",
                    &tok["--locale=".len()..],
                )?);
                i += 1;
            }
            "--opacity" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing float after --opacity (expected 0.65..=1.0)".to_string(),
                    });
                };
                opacity_override = Some(parse_ratio_in_range(cmd, "--opacity", val, 0.65, 1.0)?);
                i += 2;
            }
            _ if tok.starts_with("--opacity=") => {
                opacity_override = Some(parse_ratio_in_range(
                    cmd,
                    "--opacity",
                    &tok["--opacity=".len()..],
                    0.65,
                    1.0,
                )?);
                i += 1;
            }
            "--font-scale" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing float after --font-scale (expected 0.85..=1.35)"
                            .to_string(),
                    });
                };
                font_scale = Some(parse_ratio_in_range(cmd, "--font-scale", val, 0.85, 1.35)?);
                i += 2;
            }
            _ if tok.starts_with("--font-scale=") => {
                font_scale = Some(parse_ratio_in_range(
                    cmd,
                    "--font-scale",
                    &tok["--font-scale=".len()..],
                    0.85,
                    1.35,
                )?);
                i += 1;
            }
            "--reduced-motion" => {
                reduced_motion = Some(true);
                i += 1;
            }
            "--no-reduced-motion" => {
                reduced_motion = Some(false);
                i += 1;
            }
            "--clear-opacity" => {
                opacity_override = None;
                clear_opacity_override = true;
                i += 1;
            }
            _ if tok.starts_with('-') => {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown flag '{tok}' (expected --preset, --dark, --light, --edge, --eye-care, --corner, --locale, --opacity, --clear-opacity, --font-scale, --reduced-motion, --no-reduced-motion)"
                    ),
                });
            }
            pos => {
                if positional_idx == 0 {
                    if pos == "dark" {
                        dark = Some(true);
                    } else if pos == "light" {
                        dark = Some(false);
                    } else {
                        preset = Some(normalize_preset_id(pos));
                    }
                    positional_idx += 1;
                } else if positional_idx == 1 {
                    match pos {
                        "dark" => dark = Some(true),
                        "light" => dark = Some(false),
                        other => {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("expected dark|light, got '{other}'"),
                            });
                        }
                    }
                    positional_idx += 1;
                } else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected trailing argument '{pos}'"),
                    });
                }
                i += 1;
            }
        }
    }

    Ok(DaemonRequest::ReloadTheme {
        preset,
        dark,
        eye_care,
        corner_profile,
        rail_edge,
        locale,
        opacity_override,
        font_scale,
        reduced_motion,
        clear_opacity_override,
        dynamic_palette: None,
        wallpaper_seed: None,
        dynamic_variant: None,
        optical_frost_ring: None,
        hue_nudge_deg: None,
        chroma_scale: None,
    })
}

fn normalize_preset_id(raw: &str) -> String {
    if let Some(found) = find_preset(raw) {
        found.id.to_string()
    } else {
        raw.trim().to_string()
    }
}

fn parse_monkey_args(cmd: &str, rest: &[String]) -> Result<MonkeyCliArgs, CliParseError> {
    let mut cfg = MonkeyCliArgs::default();
    let mut i = 0usize;
    while i < rest.len() {
        let tok = rest[i].as_str();
        match tok {
            "--seed" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <u64> value after --seed".to_string(),
                    });
                };
                cfg.seed = parse_u64_flexible(cmd, "--seed", val)?;
                i += 2;
            }
            _ if tok.starts_with("--seed=") => {
                cfg.seed = parse_u64_flexible(cmd, "--seed", &tok["--seed=".len()..])?;
                i += 1;
            }
            "--rounds" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <u32> value after --rounds".to_string(),
                    });
                };
                let rounds = val.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid --rounds '{val}'"),
                })?;
                if rounds == 0 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "--rounds must be >= 1".to_string(),
                    });
                }
                cfg.rounds = rounds;
                i += 2;
            }
            _ if tok.starts_with("--rounds=") => {
                let val = &tok["--rounds=".len()..];
                let rounds = val.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid --rounds '{val}'"),
                })?;
                if rounds == 0 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "--rounds must be >= 1".to_string(),
                    });
                }
                cfg.rounds = rounds;
                i += 1;
            }
            "--report" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <path.json> after --report".to_string(),
                    });
                };
                cfg.report_path = Some(PathBuf::from(val));
                i += 2;
            }
            _ if tok.starts_with("--report=") => {
                let val = &tok["--report=".len()..];
                if val.is_empty() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "empty path in --report=".to_string(),
                    });
                }
                cfg.report_path = Some(PathBuf::from(val));
                i += 1;
            }
            "--dbus-address" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing D-Bus address after --dbus-address".to_string(),
                    });
                };
                cfg.dbus_address = Some(val.clone());
                i += 2;
            }
            _ if tok.starts_with("--dbus-address=") => {
                cfg.dbus_address = Some(tok["--dbus-address=".len()..].to_string());
                i += 1;
            }
            "--jitter-max-ms" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <u64> after --jitter-max-ms".to_string(),
                    });
                };
                cfg.jitter_max_ms = val.parse::<u64>().map_err(|_| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid --jitter-max-ms '{val}'"),
                    }
                })?;
                i += 2;
            }
            "--wayland-input" => {
                cfg.wayland_input = true;
                i += 1;
            }
            "--no-wayland-input" => {
                cfg.wayland_input = false;
                i += 1;
            }
            other => {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown monkey option '{other}' (expected --seed, --rounds, --report, --dbus-address, --jitter-max-ms, --wayland-input)"
                    ),
                });
            }
        }
    }
    Ok(cfg)
}

fn parse_u64_flexible(cmd: &str, flag: &str, raw: &str) -> Result<u64, CliParseError> {
    let trimmed = raw.trim();
    let parsed =
        if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16)
        } else {
            trimmed.parse::<u64>()
        };
    parsed.map_err(|_| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid {flag} value '{raw}'"),
    })
}

fn parse_subcommand(cmd: &str, rest: &[String]) -> Result<CliCommand, CliParseError> {
    if let Some(tab) = parse_direct_studio_subcommand(cmd) {
        return parse_studio_command(cmd, Some(tab), rest);
    }

    match cmd {
        "ping" => Ok(CliCommand::Rpc(DaemonRequest::Ping)),
        "state" | "status" => Ok(CliCommand::Rpc(DaemonRequest::GetStateSnapshot)),
        "events" | "subscribe" => {
            let mut limit = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--count" | "--limit" | "-n" => {
                        let Some(val) = rest.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing event count after --count".to_string(),
                            });
                        };
                        let n = val.parse::<usize>().map_err(|_| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("invalid count '{val}'"),
                            }
                        })?;
                        limit = Some(n);
                        i += 2;
                    }
                    other => {
                        return Err(CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unexpected argument '{other}'"),
                        });
                    }
                }
            }
            Ok(CliCommand::Events { limit })
        }

        // Surfaces
        "launcher" | "omniray" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::Launcher,
            DaemonRequest::Launcher,
        ),
        "windows" | "window-switcher" => Ok(CliCommand::Rpc(DaemonRequest::LauncherWindows)),
        "commands" | "command-palette" | "palette" => {
            Ok(CliCommand::Rpc(DaemonRequest::LauncherCommands))
        }
        "theme-toggle" | "dark-toggle" => Ok(CliCommand::Rpc(DaemonRequest::ThemeToggle)),
        "night-light-toggle" => Ok(CliCommand::Rpc(DaemonRequest::NightLightToggle)),
        "mode" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing mode (expected focus|gaming|presentation|eco|undo)"
                        .to_string(),
                });
            };
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            let normalized = raw.trim().to_ascii_lowercase();
            let canonical = match normalized.as_str() {
                "focus" | "work" | "study" => "focus",
                "gaming" | "game" => "gaming",
                "presentation" | "present" | "meeting" => "presentation",
                "eco" | "saver" | "battery" => "eco",
                "undo" | "restore" => "undo",
                _ => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "unknown mode '{raw}' (expected focus|gaming|presentation|eco|undo)"
                        ),
                    });
                }
            };
            Ok(CliCommand::Rpc(DaemonRequest::DesktopMode {
                action: canonical.to_string(),
            }))
        }
        "clipboard" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::Clipboard,
            DaemonRequest::Clipboard,
        ),
        "clipboard-clear" => Ok(CliCommand::Rpc(DaemonRequest::ClipboardClear)),
        "quick" | "deck" | "quick-deck" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::QuickDeck,
            DaemonRequest::QuickDeck,
        ),
        "island" | "dynamic-island" => {
            let action = parse_surface_action_flag(cmd, rest)?.unwrap_or(SurfaceAction::Toggle);
            Ok(CliCommand::Rpc(DaemonRequest::Surface {
                surface: ShellSurface::DynamicIsland,
                action,
            }))
        }
        "ai" | "ai-drawer" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::AiDrawer,
            DaemonRequest::AiDrawer,
        ),
        "studio" | "control" => parse_studio_command(cmd, None, rest),
        "notifications" | "notification-toggle" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::Notifications,
            DaemonRequest::Notifications,
        ),
        "notifications-clear" => Ok(CliCommand::Rpc(DaemonRequest::NotificationsClear)),
        "dnd" | "dnd-toggle" => Ok(CliCommand::Rpc(DaemonRequest::DoNotDisturbToggle)),
        "power" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::PowerMenu,
            DaemonRequest::PowerMenu,
        ),
        "bar-toggle" | "rail-toggle" => Ok(CliCommand::Rpc(DaemonRequest::BarToggle)),
        "dock-edge" | "rail-edge" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing dock edge (expected left|right|top|bottom)".to_string(),
                });
            };
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            let edge = parse_dock_edge_arg(cmd, cmd, raw)?;
            Ok(CliCommand::Rpc(DaemonRequest::SetDockEdge { edge }))
        }
        "rail-style" | "bar-style" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing rail style (expected floating_islands|unified_spine)".to_string(),
                });
            };
            let style = niridesk_ipc::RailStyle::from_slug(raw).ok_or_else(|| {
                CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown rail style '{raw}' (expected floating_islands|unified_spine)"
                    ),
                }
            })?;
            let mut show_telemetry = None;
            for arg in rest.iter().skip(1) {
                match arg.as_str() {
                    "--telemetry" | "--show-telemetry" => show_telemetry = Some(true),
                    "--no-telemetry" | "--hide-telemetry" => show_telemetry = Some(false),
                    other => {
                        return Err(CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unexpected argument '{other}'"),
                        });
                    }
                }
            }
            Ok(CliCommand::Rpc(DaemonRequest::SetRailStyle {
                style,
                show_telemetry,
            }))
        }
        "locale" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing locale (expected zh_CN|en_US|toggle)".to_string(),
                });
            };
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            if raw.trim().eq_ignore_ascii_case("toggle") {
                Ok(CliCommand::LocaleToggle)
            } else {
                let locale = parse_locale_strict(cmd, "locale", raw)?;
                Ok(CliCommand::Rpc(DaemonRequest::SetLocale { locale }))
            }
        }
        "ocr" | "ocr-capture" => {
            if let Some(extra) = rest.first() {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected argument '{extra}'"),
                });
            }
            Ok(CliCommand::Rpc(DaemonRequest::OcrCapture))
        }
        "record" | "screen-record" => {
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            match rest.first().map(String::as_str) {
                None | Some("toggle") | Some("--toggle") => {
                    Ok(CliCommand::Rpc(DaemonRequest::ScreenRecordToggle))
                }
                Some("status") | Some("--status") => Ok(CliCommand::RecordStatus),
                Some(other) => Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("expected optional toggle|status, got '{other}'"),
                }),
            }
        }
        "cast" => match rest.first().map(String::as_str) {
            None | Some("status") | Some("--status") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::CastStatus)
            }
            Some("window") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let id = match rest.get(1) {
                    None => None,
                    Some(raw) => Some(raw.parse::<u64>().map_err(|_| CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid window id '{raw}'"),
                    })?),
                };
                Ok(CliCommand::Rpc(DaemonRequest::CastSetWindow { id }))
            }
            Some("monitor") | Some("output") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let output = rest.get(1).cloned().filter(|s| !s.trim().is_empty());
                Ok(CliCommand::Rpc(DaemonRequest::CastSetMonitor { output }))
            }
            Some("clear") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::CastClearTarget))
            }
            Some("stop") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let Some(raw) = rest.get(1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <session-id> for 'cast stop'".to_string(),
                    });
                };
                let session_id = raw.parse::<u64>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid session id '{raw}'"),
                })?;
                Ok(CliCommand::Rpc(DaemonRequest::CastStop { session_id }))
            }
            Some("stop-all") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::CastStopAll))
            }
            Some(other) => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected status|window|monitor|clear|stop|stop-all, got '{other}'"),
            }),
        },
        "workspace" => match rest.first().map(String::as_str) {
            Some("rename") => {
                let mut name: Option<String> = None;
                let mut workspace: Option<String> = None;
                let mut i = 1usize;
                while i < rest.len() {
                    match rest[i].as_str() {
                        "--workspace" | "-w" => {
                            let Some(val) = rest.get(i + 1) else {
                                return Err(CliParseError::InvalidArgument {
                                    command: cmd.to_string(),
                                    reason: "missing value after --workspace".to_string(),
                                });
                            };
                            workspace = Some(val.clone());
                            i += 2;
                        }
                        _ if rest[i].starts_with("--workspace=") => {
                            workspace = Some(rest[i]["--workspace=".len()..].to_string());
                            i += 1;
                        }
                        tok if tok.starts_with('-') => {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown option '{tok}'"),
                            });
                        }
                        raw => {
                            if name.is_none() {
                                name = Some(raw.to_string());
                                i += 1;
                            } else {
                                return Err(CliParseError::InvalidArgument {
                                    command: cmd.to_string(),
                                    reason: format!("unexpected trailing argument '{raw}'"),
                                });
                            }
                        }
                    }
                }
                let Some(name) = name.filter(|s| !s.trim().is_empty()) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing workspace name for 'workspace rename <name>'".to_string(),
                    });
                };
                Ok(CliCommand::Rpc(DaemonRequest::WorkspaceRename {
                    name,
                    workspace,
                }))
            }
            Some("unname") | Some("clear-name") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let workspace = rest.get(1).cloned().filter(|s| !s.trim().is_empty());
                Ok(CliCommand::Rpc(DaemonRequest::WorkspaceClearName {
                    workspace,
                }))
            }
            other => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected rename|unname, got {other:?}"),
            }),
        },
        "overview-toggle" | "toggle-overview" => {
            ensure_no_extra_args(cmd, rest)?;
            Ok(CliCommand::Rpc(DaemonRequest::ToggleOverview))
        }
        "surface" => {
            let Some(target) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason:
                        "missing surface name (launcher|clipboard|quick|island|ai|studio|notifications|power)"
                            .to_string(),
                });
            };
            let surface = match target.as_str() {
                "launcher" | "omniray" => ShellSurface::Launcher,
                "clipboard" => ShellSurface::Clipboard,
                "quick" | "deck" | "quick-deck" => ShellSurface::QuickDeck,
                "island" | "dynamic-island" => ShellSurface::DynamicIsland,
                "ai" | "ai-drawer" => ShellSurface::AiDrawer,
                "studio" | "control" => ShellSurface::Studio(None),
                "notifications" => ShellSurface::Notifications,
                "power" => ShellSurface::PowerMenu,
                other => {
                    if let Some(tab_slug) = other.strip_prefix("studio:") {
                        let tab = resolve_studio_tab_alias(tab_slug).ok_or_else(|| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown studio tab '{tab_slug}'"),
                            }
                        })?;
                        ShellSurface::Studio(Some(tab))
                    } else {
                        return Err(CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unknown surface '{other}'"),
                        });
                    }
                }
            };
            let action =
                parse_surface_action_flag(cmd, &rest[1..])?.unwrap_or(SurfaceAction::Toggle);
            Ok(CliCommand::Rpc(DaemonRequest::Surface { surface, action }))
        }
        "osd" => Ok(CliCommand::Rpc(DaemonRequest::Osd(parse_osd_command(
            cmd, rest,
        )?))),

        // Hardware, Wallpaper, Theme & Media
        "volume" => match rest.first().map(String::as_str) {
            Some("up") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeStep { delta: step }))
            }
            Some("down") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeStep { delta: -step }))
            }
            Some("set") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let Some(raw) = rest.get(1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing target percent for 'volume set <0..150>'".to_string(),
                    });
                };
                let pct = raw
                    .trim()
                    .trim_end_matches('%')
                    .parse::<u16>()
                    .map_err(|_| CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid volume percent '{raw}'"),
                    })?;
                if pct > 150 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("volume percent {pct} exceeds 150% limit"),
                    });
                }
                Ok(CliCommand::VolumeSet { percent: pct })
            }
            Some("mute") | Some("toggle-mute") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeMuteToggle))
            }
            Some("mic") | Some("mic-mute") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::MicMuteToggle))
            }
            other => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected up|down|set|mute|mic, got {other:?}"),
            }),
        },
        "brightness" => match rest.first().map(String::as_str) {
            Some("up") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::BrightnessStep {
                    delta: step,
                }))
            }
            Some("down") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::BrightnessStep {
                    delta: -step,
                }))
            }
            Some("set") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let Some(raw) = rest.get(1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing target percent for 'brightness set <0..100>'".to_string(),
                    });
                };
                let pct = raw
                    .trim()
                    .trim_end_matches('%')
                    .parse::<u8>()
                    .map_err(|_| CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid brightness percent '{raw}'"),
                    })?;
                if pct > 100 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("brightness percent {pct} exceeds 100%"),
                    });
                }
                Ok(CliCommand::BrightnessSet { percent: pct })
            }
            other => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected up|down|set, got {other:?}"),
            }),
        },
        "media" => {
            let command = match rest.first().map(String::as_str) {
                Some("play-pause") | Some("play") | Some("pause") => MediaCommand::PlayPause,
                Some("next") => MediaCommand::Next,
                Some("previous") | Some("prev") => MediaCommand::Previous,
                Some("stop") => MediaCommand::Stop,
                other => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("expected play-pause|next|previous|stop, got {other:?}"),
                    });
                }
            };
            Ok(CliCommand::Rpc(DaemonRequest::MediaControl { command }))
        }
        "perf-cycle" => Ok(CliCommand::Rpc(DaemonRequest::PerfCycle)),
        "perf-set" => {
            let raw = rest.first().ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "expected eco|balanced|performance|gaming".to_string(),
            })?;
            let mode = PerfMode::from_slug(raw).ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("unknown perf mode '{raw}'"),
            })?;
            let auto_enabled = match rest.get(1).map(String::as_str) {
                None => None,
                Some("manual") => Some(false),
                Some("auto") => Some(true),
                Some(source) => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "unexpected perf source '{source}' (expected manual|auto)"
                        ),
                    });
                }
            };
            Ok(CliCommand::Rpc(DaemonRequest::PerfSet {
                mode,
                auto_enabled,
            }))
        }
        "perf-toggle-auto" => Ok(CliCommand::Rpc(DaemonRequest::PerfToggleAuto)),
        "perf-restore-auto" => Ok(CliCommand::Rpc(DaemonRequest::PerfSetAuto {
            enabled: true,
        })),
        "perf-status" => Ok(CliCommand::PerfStatus),
        "idle-toggle" => Ok(CliCommand::Rpc(DaemonRequest::IdleToggle)),
        "wallpaper" | "wallpaper-cycle" => match rest.first().map(String::as_str) {
            None | Some("cycle") => Ok(CliCommand::Rpc(DaemonRequest::WallpaperCycle)),
            Some("reload-display") | Some("reload") => {
                Ok(CliCommand::Rpc(DaemonRequest::WallpaperReloadDisplay))
            }
            Some("set") => {
                let path = rest.get(1).ok_or_else(|| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing image path after 'wallpaper set'".to_string(),
                })?;
                validate_wallpaper_path(cmd, path)?;
                Ok(CliCommand::Rpc(DaemonRequest::WallpaperSet {
                    path: path.clone(),
                }))
            }
            Some(direct_path) if cmd == "wallpaper" => {
                validate_wallpaper_path(cmd, direct_path)?;
                Ok(CliCommand::Rpc(DaemonRequest::WallpaperSet {
                    path: direct_path.to_string(),
                }))
            }
            Some(other) => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("unexpected argument '{other}'"),
            }),
        },
        "wallpaper-set" => {
            let path = rest.first().ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "missing wallpaper path".to_string(),
            })?;
            validate_wallpaper_path(cmd, path)?;
            Ok(CliCommand::Rpc(DaemonRequest::WallpaperSet {
                path: path.clone(),
            }))
        }
        "theme-reload" | "reload-theme" | "reload" => {
            Ok(CliCommand::Rpc(parse_theme_reload(cmd, rest)?))
        }

        // Session, Launchers & Native Color Picker
        "lock" => Ok(CliCommand::Lock),
        "launch" => {
            let Some((target, tail)) = rest.split_first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "expected terminal|files|browser|editor|audio|network|bluetooth|input"
                        .to_string(),
                });
            };
            let extra_args: Vec<String> = if tail.first().map(String::as_str) == Some("--") {
                tail[1..].to_vec()
            } else {
                tail.to_vec()
            };

            match target.as_str() {
                "terminal" | "term" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Terminal,
                    extra_args,
                }),
                "files" | "file-manager" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Files,
                    extra_args,
                }),
                "browser" | "web" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Browser,
                    extra_args,
                }),
                "editor" | "code" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Editor,
                    extra_args,
                }),
                "input" | "ime" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Input,
                    extra_args,
                }),
                "audio" | "sound" => Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                    StudioTab::AudioCapture,
                )))),
                "network" | "bluetooth" => Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                    StudioTab::NetworkRemote,
                )))),
                other => Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown launch target '{other}' (expected terminal|files|browser|editor|input|audio|network|bluetooth)"
                    ),
                }),
            }
        }
        "color-pick" => {
            let mut fmt = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--format" | "-f" => {
                        let Some(val) = rest.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing format after --format (expected hex|rgb|hsl)"
                                    .to_string(),
                            });
                        };
                        fmt = Some(ColorFormat::from_slug(val).ok_or_else(|| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown color format '{val}' (expected hex|rgb|hsl)"),
                            }
                        })?);
                        i += 2;
                    }
                    raw => {
                        fmt = Some(ColorFormat::from_slug(raw).ok_or_else(|| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown color format '{raw}' (expected hex|rgb|hsl)"),
                            }
                        })?);
                        i += 1;
                    }
                }
            }
            Ok(CliCommand::ColorPick { format: fmt })
        }

        // Shell completions (`bash` | `fish` | `zsh`)
        "completions" | "completion" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing target shell (expected bash|fish|zsh)".to_string(),
                });
            };
            if let Some(extra) = rest.get(1) {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{extra}'"),
                });
            }
            let shell = CompletionShell::from_slug(raw).ok_or_else(|| {
                CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unknown shell '{raw}' (expected bash|fish|zsh)"),
                }
            })?;
            Ok(CliCommand::Completions(shell))
        }

        // Monkey harness & quick probes
        "monkey" => Ok(CliCommand::Monkey(parse_monkey_args(cmd, rest)?)),
        "monkey-health" => Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
            MonkeyAction::HealthMetrics,
        ))),
        "monkey-tree" => Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
            MonkeyAction::InspectTree,
        ))),
        "monkey-toggle-deck" => {
            let iterations = match rest.first() {
                None => 100,
                Some(raw) => raw.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid iteration count '{raw}'"),
                })?,
            };
            Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
                MonkeyAction::RapidSurfaceToggle {
                    surface: ShellSurface::QuickDeck,
                    iterations,
                },
            )))
        }

        other => Err(CliParseError::UnknownCommand(other.to_string())),
    }
}

fn validate_wallpaper_path(cmd: &str, path: &str) -> Result<(), CliParseError> {
    if path.is_empty() || path.contains('\n') || path.contains('\r') || path.contains('\0') {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "wallpaper path must be non-empty and must not contain newline or NUL"
                .to_string(),
        });
    }
    Ok(())
}

/// Concise pure-English usage help text (`UiLocale::EnUs`).
pub const HELP_TEXT: &str = "\
niridesk-ctl — Sub-millisecond native desktop controller & chaos monkey harness

USAGE:
  niridesk-ctl [--json] [--socket <path>] <SUBCOMMAND> [ARGS...]

SURFACES & 10 STUDIO DOMAINS:
  launcher [open|close|toggle]          Toggle Omni-Ray application launcher (Mod+Space)
  windows                               Open Omni-Ray directly in Windows switcher (Mod+Ctrl+Space)
  commands                              Open Omni-Ray Command Palette with > prefix (Mod+P)
  clipboard [open|close|toggle]         Toggle Omni-Ray visual clipboard (Mod+V)
  clipboard-clear                       Clear unpinned clipboard history (Mod+Shift+V)
  ai [open|close|toggle]                Toggle AI Assistant Drawer (Mod+A)
  quick [open|close|toggle]             Toggle Quick Control Deck (Mod+Shift+A)
  control | studio [tab] [--card <id>] Toggle NiriDesk Studio (Mod+I), or jump directly to a card
    Pages:   home (overview), appearance, wallpapers, display-input, audio-capture, network-remote,
             performance-gaming, storage-services, packages-security,
             notifications-keybinds, configs-audit
  notifications | notification-toggle   Toggle Notification & Calendar Drawer (Mod+N)
  notifications-clear                   Dismiss all notifications
  dnd                                   Toggle Do Not Disturb focus mode
  theme-toggle                          Flip Dark/Light theme polarity live (Mod+Alt+D)
  night-light-toggle                    Toggle Night Light warm filter live (Mod+Alt+N)
  mode <focus|gaming|presentation|eco|undo>
                                        Apply a 1-click desktop scene mode or restore baseline
  power                                 Open Tactile Power Overlay (Ctrl+Alt+Delete)
  surface <name> [open|close|toggle]    Control any named shell surface directly
  bar-toggle                            Toggle Spatial Rail auto-hide (Mod+J)
  dock-edge <left|right|top|bottom>     Move Spatial Rail to left, right, top, or bottom edge
  rail-style <floating_islands|unified_spine> [--telemetry|--no-telemetry]
                                        Switch multi-island or classic unified Spatial Rail layout
  locale <zh_CN|en_US|toggle>           Switch desktop UI language live
  osd <kind> [value]                    Show non-focus-stealing Micro-OSD

CAPTURE, HARDWARE, MEDIA & THEMES:
  ocr                                   Capture region screen OCR to clipboard (Mod+Shift+O)
  record [toggle|status]                Toggle hardware screen recording or query status (Mod+Shift+R)
  cast [status|window [id]|monitor [out]|clear|stop <session-id>|stop-all]
                                        Inspect or retarget active Niri 26.04 screencast streams
  workspace rename <name> [--workspace <ref>] | unname [ref]
                                        Temporarily rename a runtime Niri workspace (non-persistent)
  overview-toggle                       Toggle Niri native Overview mode
  color-pick [--format hex|rgb|hsl]     Pick screen pixel via Niri, copy color & show swatch OSD
  volume <up|down|set|mute|mic> [step]  Step/set PipeWire sink volume or toggle mute/mic
  brightness <up|down|set> [step]       Step/set backlight or DDC/CI monitor brightness
  media <play-pause|next|previous|stop> Dispatch MPRIS playback command
  perf-cycle                            Cycle Eco -> Balanced -> Performance -> Gaming (Mod+Ctrl+P)
  perf-set <eco|balanced|performance|gaming> [manual|auto]
  perf-toggle-auto | perf-restore-auto  Toggle or re-enable automatic game performance mode
  perf-status                           Print active performance mode & quantum state
  idle-toggle                           Toggle Wayland idle inhibitor (Mod+Ctrl+I)
  wallpaper [cycle|set <path>|reload-display]
                                        Cycle playlist, set wallpaper, or reload display prefs (Mod+Ctrl+T)
  reload | theme-reload [--preset <id>] [--dark|--light] [--edge <left|right|top|bottom>]
                        [--eye-care <standard|comfort|night_warm>]
                        [--corner <architectural_crisp|soft_tactile|technical_chamfer>]
                        [--locale <zh_CN|en_US>] [--opacity <0.65..1.0>|--clear-opacity]
                        [--font-scale <0.85..1.35>] [--reduced-motion|--no-reduced-motion]

SESSION, APPS & INTROSPECTION:
  lock                                  Lock via daemon or fallback directly to niridesk-lock (Mod+L)
  launch <terminal|files|browser|editor|input|audio|network|bluetooth>
                                        Direct execvp of preferred installed application or Studio tab
  status | ping | events [--count <n>]  Inspect daemon health or watch live IPC events
  monkey [--seed <u64>] [--rounds <u32>] [--wayland-input] [--report <path.json>]
                                        Execute 5-stage deterministic Chaos Monkey Test Suite
  completions <bash|fish|zsh>           Generate native shell completion script
";

/// Pure-Chinese usage help text (`UiLocale::ZhCn`).
pub const HELP_TEXT_ZH: &str = "\
NiriDesk 原生桌面命令行控制器

用法：
  niridesk-ctl [--json] [--socket <路径>] <子命令> [参数...]

桌面浮层与 10 大系统设置域：
  launcher        切换 Omni-Ray 应用启动器 (Mod+Space)
  windows         直开 Omni-Ray 窗口切换视图 (Mod+Ctrl+Space)
  commands        直开 Omni-Ray 命令面板 (Mod+P)
  clipboard       切换剪贴板历史面板 (Mod+V)
  clipboard-clear 清空未固定剪贴板记录 (Mod+Shift+V)
  ai              切换 AI 助手侧栏 (Mod+A)
  quick           切换快捷控制面板 (Mod+Shift+A)
  studio          打开 Studio 系统设置工作台或直达指定设置卡片 (Mod+I)
  notifications       切换通知与日历抽屉 (Mod+N)
  notifications-clear 清空全部历史通知
  dnd                 切换勿扰模式
  theme-toggle        即时切换深浅色主题 (Mod+Alt+D)
  night-light-toggle  即时切换护眼夜览滤镜 (Mod+Alt+N)
  mode                一键切换桌面场景模式或恢复先前状态
  power               打开电源会话菜单 (Ctrl+Alt+Delete)
  surface             按名称直接打开、关闭或切换浮层界面
  bar-toggle          切换 空间侧栏显示或自动隐藏 (Mod+J)
  dock-edge           切换侧栏停靠边缘（左侧、右侧、顶部、底部）
  rail-style          切换多段悬浮岛或经典贯通式侧栏形态
  locale              即时切换界面语言（简体中文 / English）
  osd                 显示非抢占焦点微提示浮层

录屏识字、硬件、媒体与主题：
  ocr                 选区离线屏幕识字并写入剪贴板 (Mod+Shift+O)
  record              切换 GPU 硬件录屏或查看录制状态 (Mod+Shift+R)
  cast                查询或切换当前 Niri 投屏目标与停止会话
  workspace           临时重命名或清除当前会话工作区名称
  overview-toggle     切换 Niri 原生总览视图
  color-pick          Niri 原生屏幕像素取色 (Mod+Shift+C)
  volume              调节 PipeWire 音量或静音开关
  brightness          调节屏幕背光或 DDC/CI 硬件亮度
  media               发送 MPRIS 媒体播放控制指令
  perf-cycle          循环切换四档性能模式 (Mod+Ctrl+P)
  perf-set            指定性能档位及手动或自动切换模式
  perf-toggle-auto    切换自动游戏性能识别开关 (Mod+Ctrl+Shift+P)
  perf-status         查询当前性能档位与音频周期
  idle-toggle         切换 Wayland 空闲常亮唤醒锁 (Mod+Ctrl+I)
  wallpaper           切换壁纸、指定路径或重载壁纸显示参数 (Mod+Ctrl+T)
  reload              热重载桌面组件、主题配置与合成器规则 (Mod+Ctrl+R)
  theme-reload        热重载 19 套 WCAG AAA 主题预设、停靠边缘、语言、透明度与字号缩放

会话、启动与诊断：
  lock            锁定会话或回退直调原生锁屏 (Mod+L)
  launch          启动首选终端、文件管理器、浏览器、编辑器或 Fcitx5 配置
  status | ping   查询守护进程实时状态快照与通信延迟
  events          订阅实时 IPC 事件流
  monkey          运行 5 阶段自动化混沌压力测试套件
  completions     生成指定终端环境的自动补全脚本（bash / fish / zsh）
";

/// Return single-language usage text matching `locale`.
pub const fn help_text_for_locale(locale: UiLocale) -> &'static str {
    match locale {
        UiLocale::ZhCn => HELP_TEXT_ZH,
        UiLocale::EnUs => HELP_TEXT,
    }
}
