//! CLI parsers for `osd` notifications, `theme-reload`, dock edge, eye care,
//! corner profile, locale, and preset normalization.

use niridesk_design::{CornerProfile, EyeCareMode, find_preset};
use niridesk_ipc::{DaemonRequest, DockEdge, OsdPayload, PerfMode, UiLocale};

use super::parse_core::parse_bool_token;
use super::types::CliParseError;

pub(super) fn parse_osd_command(cmd: &str, rest: &[String]) -> Result<OsdPayload, CliParseError> {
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

pub(super) fn parse_dock_edge_arg(cmd: &str, flag: &str, raw: &str) -> Result<DockEdge, CliParseError> {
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

pub(super) fn parse_locale_strict(cmd: &str, flag: &str, raw: &str) -> Result<UiLocale, CliParseError> {
    UiLocale::try_from_code(raw).ok_or_else(|| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid {flag} '{raw}' (expected zh_CN|en_US)"),
    })
}

pub(super) fn parse_theme_reload(cmd: &str, rest: &[String]) -> Result<DaemonRequest, CliParseError> {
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

