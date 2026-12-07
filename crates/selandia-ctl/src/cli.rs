//! Command-line parser for `selandia-ctl` supporting both modern subcommands
//! and 100% drop-in compatibility aliases from legacy `niri/scripts/desktop` and `binds/*.kdl`.

use std::path::PathBuf;

use selandia_design::find_preset;
use selandia_ipc::{
    DaemonRequest, MediaCommand, MonkeyAction, OsdPayload, PerfMode, ShellSurface, StudioTab,
    SurfaceAction,
};
use thiserror::Error;

/// CLI argument parsing errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CliParseError {
    #[error(
        "missing subcommand (expected e.g. launcher, clipboard, quick, studio, notifications, dnd, power, bar-toggle, osd, volume, brightness, media, perf-cycle, perf-set, perf-status, wallpaper, theme-reload, lock, launch, color-pick, status, ping, events, monkey)"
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

/// Native zero-Python application launcher categories (`selandia-ctl launch <category>`).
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

/// Color formatting target for `selandia-ctl color-pick`.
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

/// CLI options for `selandia-ctl monkey`.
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

/// Parsed top-level action for `selandia-ctl`.
#[derive(Debug, Clone, PartialEq)]
pub enum CliCommand {
    Help,
    Version,
    /// Direct single-shot RPC call to `selandia-shell`.
    Rpc(DaemonRequest),
    /// Set absolute audio sink volume (`0..=150`) computed against current snapshot.
    VolumeSet { percent: u16 },
    /// Set absolute display brightness (`0..=100`) computed against current snapshot.
    BrightnessSet { percent: u8 },
    /// Query and display current 4-stage performance profile & auto-game state.
    PerfStatus,
    /// Lock session via daemon RPC with direct `execvp("selandia-lock")` fallback if unreachable.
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

/// Map both canonical Studio slugs and legacy 25-tab `niri/scripts/desktop` page aliases
/// to one of the 6 consolidated `StudioTab` domains.
pub fn resolve_studio_tab_alias(raw: &str) -> Option<StudioTab> {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(tab) = StudioTab::from_slug(&normalized) {
        return Some(tab);
    }
    match normalized.as_str() {
        // Domain 1: Visual & Themes
        "appearance" | "wallpapers" | "theme" | "desktop" | "preferences" | "language" => {
            Some(StudioTab::VisualThemes)
        }
        // Domain 2: Display & Niri Layout
        "displays" | "monitors" | "capture" => Some(StudioTab::DisplayLayout),
        // Domain 3: Audio & Streams
        "sound" | "volume-settings" => Some(StudioTab::AudioStreams),
        // Domain 4: Network & Bluetooth
        "network" | "wifi" | "bluetooth" | "bt" | "remote" => Some(StudioTab::NetworkBluetooth),
        // Domain 5: Performance & Hardware
        "performance" | "hardware" | "gaming" | "system" | "monitor" | "power-settings"
        | "storage" | "virtualization" => Some(StudioTab::PerformanceHardware),
        // Domain 6: Keybinds, Snapshots & Config
        "shortcuts" | "configs" | "config" | "backup" | "input" | "security" | "applications"
        | "time" | "startup" | "services" | "logs" | "packages" | "ai" | "calendar" => {
            Some(StudioTab::KeybindsConfig)
        }
        _ => None,
    }
}

/// Top-level direct Studio tab aliases accepted as first-class subcommands
/// (e.g. `selandia-ctl appearance`, `selandia-ctl sound`, `selandia-ctl shortcuts`).
fn parse_direct_studio_subcommand(cmd: &str) -> Option<StudioTab> {
    match cmd {
        "appearance" | "wallpapers" | "displays" | "sound" | "network" | "bluetooth"
        | "performance" | "shortcuts" | "configs" | "config" | "backup" | "gaming" | "hardware"
        | "system" | "monitor" | "input" | "desktop" | "power-settings" | "preferences"
        | "security" | "storage" | "applications" | "language" | "time" | "startup"
        | "services" | "logs" | "packages" | "remote" | "capture" | "virtualization" | "ai"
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
/// `DaemonRequest::LockSession`, and `perf-status` returns `DaemonRequest::GetStateSnapshot`.
pub fn parse_cli_request<I, S>(args: I) -> Result<DaemonRequest, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let invocation = parse_cli(args)?;
    match invocation.command {
        CliCommand::Rpc(req) => Ok(req),
        CliCommand::Lock => Ok(DaemonRequest::LockSession),
        CliCommand::PerfStatus => Ok(DaemonRequest::GetStateSnapshot),
        CliCommand::VolumeSet { percent } => Ok(DaemonRequest::Osd(OsdPayload::Volume {
            percent,
            muted: percent == 0,
            device_label: None,
        })),
        CliCommand::BrightnessSet { percent } => Ok(DaemonRequest::Osd(OsdPayload::Brightness {
            percent,
            output_name: None,
        })),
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

fn parse_surface_action_flag(cmd: &str, rest: &[String]) -> Result<Option<SurfaceAction>, CliParseError> {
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
                label: label.unwrap_or_else(|| "Selandia Nyx".to_string()),
                progress,
            })
        }
        other_kind => {
            // Concise `selandia-ctl osd <kind/icon> <value>` fallback into `OsdPayload::Custom`.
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

fn parse_theme_reload(cmd: &str, rest: &[String]) -> Result<DaemonRequest, CliParseError> {
    let mut preset: Option<String> = None;
    let mut dark: Option<bool> = None;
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
            _ if tok.starts_with('-') => {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unknown flag '{tok}' (expected --preset <id>, --dark, --light)"),
                });
            }
            pos => {
                if positional_idx == 0 {
                    if pos == "dark" && preset.is_some() {
                        dark = Some(true);
                    } else if pos == "light" && preset.is_some() {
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

    Ok(DaemonRequest::ReloadTheme { preset, dark })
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
    let parsed = if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X"))
    {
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
        return Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(tab))));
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
        "studio" | "control" => {
            let tab = match rest.first().map(String::as_str) {
                None | Some("open") | Some("toggle") | Some("close") => None,
                Some(raw) => Some(resolve_studio_tab_alias(raw).ok_or_else(|| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unknown studio tab '{raw}'"),
                    }
                })?),
            };
            let action_slice = if tab.is_some() { &rest[1..] } else { rest };
            wrap_surface_or_default(
                cmd,
                action_slice,
                ShellSurface::Studio(tab),
                DaemonRequest::Studio(tab),
            )
        }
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
        "surface" => {
            let Some(target) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing surface name (launcher|clipboard|quick|studio|notifications|power)"
                        .to_string(),
                });
            };
            let surface = match target.as_str() {
                "launcher" | "omniray" => ShellSurface::Launcher,
                "clipboard" => ShellSurface::Clipboard,
                "quick" | "deck" | "quick-deck" => ShellSurface::QuickDeck,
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
            let action = parse_surface_action_flag(cmd, &rest[1..])?.unwrap_or(SurfaceAction::Toggle);
            Ok(CliCommand::Rpc(DaemonRequest::Surface { surface, action }))
        }
        "osd" => Ok(CliCommand::Rpc(DaemonRequest::Osd(parse_osd_command(
            cmd, rest,
        )?))),

        // Hardware, Wallpaper, Theme & Media
        "volume" => match rest.first().map(String::as_str) {
            Some("up") => {
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeStep { delta: step }))
            }
            Some("down") => {
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeStep { delta: -step }))
            }
            Some("set") => {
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
                Ok(CliCommand::Rpc(DaemonRequest::VolumeMuteToggle))
            }
            Some("mic") | Some("mic-mute") => Ok(CliCommand::Rpc(DaemonRequest::MicMuteToggle)),
            other => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected up|down|set|mute|mic, got {other:?}"),
            }),
        },
        "brightness" => match rest.first().map(String::as_str) {
            Some("up") => {
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::BrightnessStep {
                    delta: step,
                }))
            }
            Some("down") => {
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::BrightnessStep {
                    delta: -step,
                }))
            }
            Some("set") => {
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
            if let Some(source) = rest.get(1)
                && !matches!(source.as_str(), "manual" | "auto")
            {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected perf source '{source}' (expected manual|auto)"),
                });
            }
            Ok(CliCommand::Rpc(DaemonRequest::PerfSet { mode }))
        }
        "perf-toggle-auto" | "perf-restore-auto" => {
            Ok(CliCommand::Rpc(DaemonRequest::PerfToggleAuto))
        }
        "perf-status" => Ok(CliCommand::PerfStatus),
        "idle-toggle" => Ok(CliCommand::Rpc(DaemonRequest::IdleToggle)),
        "wallpaper" | "wallpaper-cycle" => match rest.first().map(String::as_str) {
            None | Some("cycle") => Ok(CliCommand::Rpc(DaemonRequest::WallpaperCycle)),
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
                // Compatibility with `niri/scripts/desktop` lines 208-210 routing directly to Studio tabs:
                "audio" | "sound" => Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                    StudioTab::AudioStreams,
                )))),
                "network" | "bluetooth" => Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                    StudioTab::NetworkBluetooth,
                )))),
                other => Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown launch target '{other}' (expected terminal|files|browser|editor)"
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

/// Concise usage help text displayed on `selandia-ctl --help`.
pub const HELP_TEXT: &str = "\
selandia-ctl — Sub-millisecond native desktop controller & chaos monkey harness

USAGE:
  selandia-ctl [--json] [--socket <path>] <SUBCOMMAND> [ARGS...]

SURFACES & STUDIO DOMAINS:
  launcher [open|close|toggle]          Toggle Omni-Ray application launcher (Mod+Space)
  clipboard [open|close|toggle]         Toggle Omni-Ray visual clipboard (Mod+V)
  clipboard-clear                       Clear unpinned clipboard history (Mod+Shift+V)
  quick                                 Toggle Edge Quick Control Deck
  control | studio [tab]                Toggle 6-Domain Spatial Studio (Mod+I)
    Direct tab aliases: appearance, wallpapers, displays, sound, network,
                        bluetooth, performance, shortcuts, configs, backup
  notifications | notification-toggle   Toggle Notification & Lunar Drawer (Mod+N)
  notifications-clear                   Dismiss all notifications
  dnd                                   Toggle Do Not Disturb focus mode
  power                                 Open Tactile Power Overlay (Ctrl+Alt+Delete)
  bar-toggle                            Toggle Nyx Rail Zen auto-hide (Mod+J)
  osd <kind> [value]                    Show non-focus-stealing Micro-OSD

HARDWARE, MEDIA & THEMES:
  volume <up|down|set|mute|mic> [step]  Step/set PipeWire sink volume or toggle mute/mic
  brightness <up|down|set> [step]       Step/set backlight or DDC/CI monitor brightness
  media <play-pause|next|previous|stop> Dispatch MPRIS playback command
  perf-cycle                            Cycle Eco -> Balanced -> Performance -> Gaming (Mod+Ctrl+P)
  perf-set <eco|balanced|performance|gaming>
  perf-toggle-auto                      Toggle automatic game/workload performance mode
  perf-status                           Print active performance mode & quantum state
  idle-toggle                           Toggle Wayland idle inhibitor (Mod+Ctrl+I)
  wallpaper [cycle | set <path>]        Cycle playlist or crossfade to image (Mod+Ctrl+T)
  theme-reload [--preset <id>] [--dark|--light]

SESSION, APPS & INTROSPECTION:
  lock                                  Lock via daemon or fallback directly to selandia-lock (Mod+L)
  launch <terminal|files|browser|editor>
                                        Direct zero-Python execvp of preferred installed app
  color-pick [--format hex|rgb|hsl]     Pick screen pixel via Niri, copy #RRGGBB & show swatch OSD
  status | ping | events [--count <n>]  Inspect daemon health or watch live IPC events
  monkey [--seed <u64>] [--rounds <u32>] [--report <path.json>]
                                        Execute 5-stage deterministic Chaos Monkey Test Suite
";
