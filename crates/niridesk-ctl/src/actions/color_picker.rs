//! Native `niri msg --json pick-color` parser, swatch formatting, `wl-copy` sync, and OSD
//! dispatch pipeline for `niridesk-ctl`.
//!
//! - **Owns**: `impl PickedColor`, `parse_niri_picked_color`, `read_preferred_picker_format`,
//!   `execute_color_pick`, `format_picked_color_osd_label`, and `dispatch_picked_color_to_shell`.
//! - **Does NOT own**: CLI routing (`dispatch.rs`) or launcher resolution (`launcher.rs`).
//! - **Safety invariants**: Rejects non-finite RGB channels, skips symlinks when reading
//!   `omni_frontend_state.json`, and bounds `wl-copy` subprocess writes to 2s with `kill_on_drop(true)`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, OsdPayload, UiLocale,
};

use super::launcher::find_executable_in_path;
use super::{CtlError, PickedColor, resolve_active_cli_locale};
use crate::cli::{ColorFormat, OutputFormat};

impl PickedColor {
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn to_rgb_css(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    pub fn to_hsl_css(self) -> String {
        let rf = f64::from(self.r) / 255.0;
        let gf = f64::from(self.g) / 255.0;
        let bf = f64::from(self.b) / 255.0;
        let max = rf.max(gf).max(bf);
        let min = rf.min(gf).min(bf);
        let lightness = (max + min) * 0.5;

        let (hue, sat) = if (max - min).abs() < 1e-9 {
            (0.0, 0.0)
        } else {
            let d = max - min;
            let s = if lightness > 0.5 {
                d / (2.0 - max - min)
            } else {
                d / (max + min)
            };
            let h = if (max - rf).abs() < 1e-9 {
                let mut seg = (gf - bf) / d;
                if gf < bf {
                    seg += 6.0;
                }
                seg
            } else if (max - gf).abs() < 1e-9 {
                ((bf - rf) / d) + 2.0
            } else {
                ((rf - gf) / d) + 4.0
            };
            (h * 60.0, s)
        };

        format!(
            "hsl({}, {}%, {}%)",
            hue.round() as i32,
            (sat * 100.0).round() as i32,
            (lightness * 100.0).round() as i32
        )
    }

    pub fn format(self, fmt: ColorFormat) -> String {
        match fmt {
            ColorFormat::Hex => self.to_hex(),
            ColorFormat::Rgb => self.to_rgb_css(),
            ColorFormat::Hsl => self.to_hsl_css(),
        }
    }
}

/// Parse JSON output emitted by `niri msg --json pick-color`.
///
/// Supports both `{"rgb": [r, g, b]}` (`niri msg --json` unwrapped) and
/// `{"PickedColor": {"rgb": [r, g, b]}}` / `{"Ok": {"PickedColor": {"rgb": [r, g, b]}}}`
/// across normalized `0.0..=1.0` floats or `0..=255` byte channels.
pub fn parse_niri_picked_color(json_text: &str) -> Result<PickedColor, CtlError> {
    let val: serde_json::Value = serde_json::from_str(json_text.trim())
        .map_err(|e| CtlError::ColorPick(format!("invalid Niri pick-color JSON: {e}")))?;

    let rgb_arr = val
        .get("rgb")
        .or_else(|| val.get("PickedColor").and_then(|p| p.get("rgb")))
        .or_else(|| {
            val.get("Ok")
                .and_then(|ok| ok.get("PickedColor"))
                .and_then(|p| p.get("rgb"))
        })
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            CtlError::ColorPick("missing 'rgb' array in Niri pick-color output".to_string())
        })?;

    if rgb_arr.len() < 3 {
        return Err(CtlError::ColorPick(
            "expected at least 3 RGB channels".to_string(),
        ));
    }

    let raw_channels = [
        rgb_arr[0].as_f64(),
        rgb_arr[1].as_f64(),
        rgb_arr[2].as_f64(),
    ];
    let [Some(c0), Some(c1), Some(c2)] = raw_channels else {
        return Err(CtlError::ColorPick(
            "non-numeric RGB channel in pick-color output".to_string(),
        ));
    };
    if !c0.is_finite() || !c1.is_finite() || !c2.is_finite() {
        return Err(CtlError::ColorPick(
            "non-finite RGB channel in pick-color output".to_string(),
        ));
    }

    // Niri emits normalized 0.0..=1.0 sRGB floats; also handle 0..=255 integer scale if > 1.001.
    let uses_byte_scale = c0 > 1.001 || c1 > 1.001 || c2 > 1.001;
    let to_u8 = |v: f64| -> u8 {
        if uses_byte_scale {
            v.round().clamp(0.0, 255.0) as u8
        } else {
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    };

    Ok(PickedColor {
        r: to_u8(c0),
        g: to_u8(c1),
        b: to_u8(c2),
    })
}

fn read_preferred_picker_format() -> ColorFormat {
    let Some(state_base) = env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
    else {
        return ColorFormat::Hex;
    };
    let path = state_base.join("niridesk/omni_frontend_state.json");
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return ColorFormat::Hex;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return ColorFormat::Hex;
    }
    let Ok(raw) = fs::read_to_string(&path) else {
        return ColorFormat::Hex;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return ColorFormat::Hex;
    };
    val.get("capture.picker_format")
        .and_then(serde_json::Value::as_str)
        .and_then(ColorFormat::from_slug)
        .unwrap_or(ColorFormat::Hex)
}

pub(super) async fn execute_color_pick(
    sock: &Path,
    explicit_fmt: Option<ColorFormat>,
    output_format: OutputFormat,
) -> Result<(), CtlError> {
    let niri_output = tokio::process::Command::new("niri")
        .args(["msg", "--json", "pick-color"])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| {
            CtlError::ColorPick(format!("failed to invoke 'niri msg --json pick-color': {e}"))
        })?;

    if !niri_output.status.success() {
        let stderr = String::from_utf8_lossy(&niri_output.stderr);
        let detail = stderr.trim();
        return Err(CtlError::ColorPick(if detail.is_empty() {
            "color pick cancelled".to_string()
        } else {
            detail.to_string()
        }));
    }

    let stdout = String::from_utf8_lossy(&niri_output.stdout);
    let color = parse_niri_picked_color(&stdout)?;
    let fmt = explicit_fmt.unwrap_or_else(read_preferred_picker_format);
    let formatted = color.format(fmt);
    let hex = color.to_hex();

    dispatch_picked_color_to_shell(sock, color, &formatted).await;

    // Best-effort `wl-copy` sync offloaded to async process with timeout so Tokio reactor stays unblocked.
    if let Some(wl_copy) = find_executable_in_path("wl-copy", None)
        && let Ok(mut child) = tokio::process::Command::new(wl_copy)
            .args(["--type", "text/plain;charset=utf-8"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
    {
        use tokio::io::AsyncWriteExt;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                stdin.write_all(formatted.as_bytes()),
            )
            .await;
            let _ = stdin.shutdown().await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }

    if output_format == OutputFormat::Json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "value": formatted,
                "hex": hex,
                "rgb": [color.r, color.g, color.b],
                "hsl": color.to_hsl_css(),
            }))
            .unwrap_or_default()
        );
    } else {
        println!("{formatted}");
    }
    Ok(())
}

/// Format a strictly single-language OSD swatch label for [`PickedColor`].
pub fn format_picked_color_osd_label(color: PickedColor, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "已复制 {}（RGB {}, {}, {}）",
            color.to_hex(),
            color.r,
            color.g,
            color.b
        ),
        UiLocale::EnUs => format!(
            "Copied {} (RGB {}, {}, {})",
            color.to_hex(),
            color.r,
            color.g,
            color.b
        ),
    }
}

/// Push a picked color into the `niridesk-shell` clipboard store AND trigger a non-focus-stealing
/// single-language `OsdPayload::Custom` swatch toast over `sock`.
pub async fn dispatch_picked_color_to_shell(
    sock: &Path,
    color: PickedColor,
    clipboard_text: &str,
) -> bool {
    let Ok(mut client) = IpcClient::connect(sock).await else {
        return false;
    };

    let daemon_locale = match client.call(DaemonRequest::GetStateSnapshot).await {
        Ok(DaemonResponse::StateSnapshot(snap)) => snap.locale,
        _ => resolve_active_cli_locale(),
    };

    let clip_ok = client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
            mime_type: "text/plain;charset=utf-8".to_string(),
            payload: clipboard_text.as_bytes().to_vec(),
        }))
        .await
        .is_ok();

    // Persist into Studio's 24-Color Swatch History (`StateStore` + `color_swatches.json`)
    // so `Mod+Shift+C` colors appear immediately in Studio's Capture / OCR & Swatches panel.
    let _ = client
        .call(DaemonRequest::RecordColorSwatch {
            r: color.r,
            g: color.g,
            b: color.b,
        })
        .await;

    let swatch_label = format_picked_color_osd_label(color, daemon_locale);
    let osd_ok = client
        .call(DaemonRequest::Osd(OsdPayload::Custom {
            icon: format!("color-swatch:{}", color.to_hex()),
            label: swatch_label,
            progress: None,
        }))
        .await
        .is_ok();

    clip_ok && osd_ok
}
