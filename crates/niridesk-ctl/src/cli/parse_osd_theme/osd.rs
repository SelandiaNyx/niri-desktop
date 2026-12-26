//! CLI parser for `niridesk-ctl osd <kind> [...]` notification payloads.
//!
//! - **Owns**: Strict parsing and bounds clamping for `volume`, `mic`, `brightness`,
//!   `perf`, `idle`, `dnd`, `wallpaper`, `media`, `custom`, and shorthand custom OSD payloads.
//! - **Does NOT own**: Theme reload flags, scalar theme validators, or Unix socket RPC.
//! - **Safety & boundaries**: Pure in-memory parsing; rejects missing kinds, out-of-range
//!   volume/brightness percentages, and malformed numeric/boolean tokens with `CliParseError`.

use niridesk_ipc::{OsdPayload, PerfMode};

use super::super::parse_core::parse_bool_token;
use super::super::parse_monkey::validate_wallpaper_path;
use super::super::types::CliParseError;

pub(in super::super) fn parse_osd_command(
    cmd: &str,
    rest: &[String],
) -> Result<OsdPayload, CliParseError> {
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
                        let trimmed = raw.trim();
                        let cleaned = trimmed.strip_suffix('%').unwrap_or(trimmed);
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
                        let trimmed = raw.trim();
                        let cleaned = trimmed.strip_suffix('%').unwrap_or(trimmed);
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
            validate_wallpaper_path(cmd, path)?;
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
                        if !parsed.is_finite() {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("non-finite progress float '{val}'"),
                            });
                        }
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
                .filter(|p| p.is_finite())
                .map(|p| p.clamp(0.0, 1.0));
            Ok(OsdPayload::Custom {
                icon: other_kind.to_string(),
                label: val.clone(),
                progress,
            })
        }
    }
}
