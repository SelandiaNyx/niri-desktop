//! Native `niri msg --json pick-color` parser, swatch formatting, `wl-copy` sync, and OSD
//! dispatch pipeline for `niridesk-ctl`.
//!
//! - **Owns**: `impl PickedColor`, `parse_niri_picked_color`, `read_preferred_picker_format`,
//!   `execute_color_pick`, `format_picked_color_osd_label`, and `dispatch_picked_color_to_shell`.
//! - **Does NOT own**: CLI routing (`dispatch.rs`) or launcher resolution (`launcher.rs`).
//! - **Safety invariants**: Rejects non-finite RGB channels, skips symlinks when reading
//!   `omni_frontend_state.json`, resolves `niri` and `wl-copy` strictly from absolute `PATH`
//!   segments (clearing child env to a minimal validated allowlist), reads `niri msg --json
//!   pick-color` through concurrent `64 KiB` draining pipes with a generous 180s interactive
//!   timeout (kill+reap on expiry), and bounds `wl-copy` writes/wait to 2s with `kill_on_drop(true)`
//!   plus kill+reap on timeout or wait error.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, OsdPayload, UiLocale,
};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{CtlError, PickedColor, resolve_active_cli_locale};
use crate::cli::{ColorFormat, OutputFormat};

const MAX_PICK_COLOR_STREAM_BYTES: usize = 64 * 1024;
const PICK_COLOR_TIMEOUT: Duration = Duration::from_secs(180);
const PICK_COLOR_REAP_GRACE: Duration = Duration::from_millis(200);
const WL_COPY_TIMEOUT: Duration = Duration::from_secs(2);
const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin";

fn is_safe_abs_path(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    bytes.starts_with(b"/")
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn is_safe_wayland_display(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    if bytes.is_empty() || bytes.iter().any(|&b| b < 0x20 || b == 0x7f) {
        return false;
    }
    if bytes.starts_with(b"/") {
        return is_safe_abs_path(val);
    }
    bytes != b"." && bytes != b".." && !bytes.contains(&b'/')
}

fn resolve_strict_bin_in_path(bin: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if bin.is_empty()
        || bin == "."
        || bin == ".."
        || bin.starts_with('-')
        || bin.contains(['/', '\0'])
    {
        return None;
    }
    let path_var = path_var?;
    env::split_paths(path_var).find_map(|dir| {
        if dir.as_os_str().is_empty()
            || !dir.is_absolute()
            || dir.as_os_str().as_bytes().contains(&0)
            || dir
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return None;
        }
        let candidate = dir.join(bin);
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(candidate)
    })
}

fn apply_ipc_env(cmd: &mut tokio::process::Command, include_niri_socket: bool) {
    cmd.env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|v| is_safe_abs_path(v)) {
        cmd.env("XDG_RUNTIME_DIR", dir);
    }
    if let Some(disp) = env::var_os("WAYLAND_DISPLAY").filter(|v| is_safe_wayland_display(v)) {
        cmd.env("WAYLAND_DISPLAY", disp);
    }
    if include_niri_socket
        && let Some(sock) = env::var_os("NIRI_SOCKET").filter(|v| is_safe_abs_path(v))
    {
        cmd.env("NIRI_SOCKET", sock);
    }
}

/// Read up to `cap` bytes from an async pipe while draining any surplus bytes into a small
/// stack scratch buffer until EOF so `niri` never hits premature `SIGPIPE` and memory stays capped.
async fn read_pipe_bounded<R: AsyncRead + Unpin>(mut reader: R, cap: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut scratch = vec![0_u8; 4096];
    loop {
        match reader.read(&mut scratch).await {
            Ok(0) => break,
            Ok(n) => {
                let rem = cap.saturating_sub(kept.len());
                if rem > 0 {
                    let take = n.min(rem);
                    kept.extend_from_slice(&scratch[..take]);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    kept
}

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
    let Some(raw) = super::read_string_bounded(&path, 256 * 1024, true) else {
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
    let Some(niri_bin) = resolve_strict_bin_in_path("niri", env::var_os("PATH").as_deref()) else {
        return Err(CtlError::ColorPick(
            "'niri' executable not found in absolute PATH".to_string(),
        ));
    };
    let mut cmd = tokio::process::Command::new(niri_bin);
    cmd.args(["msg", "--json", "pick-color"]);
    apply_ipc_env(&mut cmd, true);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            CtlError::ColorPick(format!("failed to invoke 'niri msg --json pick-color': {e}"))
        })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    // Generous interactive timeout: users may take well over 5s to choose a pixel.
    let waited = tokio::time::timeout(PICK_COLOR_TIMEOUT, async {
        let out_fut = async {
            match stdout_pipe {
                Some(pipe) => read_pipe_bounded(pipe, MAX_PICK_COLOR_STREAM_BYTES).await,
                None => Vec::new(),
            }
        };
        let err_fut = async {
            match stderr_pipe {
                Some(pipe) => read_pipe_bounded(pipe, MAX_PICK_COLOR_STREAM_BYTES).await,
                None => Vec::new(),
            }
        };
        let (raw_out, raw_err, status_res) = tokio::join!(out_fut, err_fut, child.wait());
        status_res.map(|status| (raw_out, raw_err, status))
    })
    .await;

    let (raw_out, raw_err, status) = match waited {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(e)) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(PICK_COLOR_REAP_GRACE, child.wait()).await;
            return Err(CtlError::ColorPick(format!(
                "failed to wait on 'niri msg --json pick-color': {e}"
            )));
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(PICK_COLOR_REAP_GRACE, child.wait()).await;
            return Err(CtlError::ColorPick(format!(
                "'niri msg --json pick-color' timed out after {}s",
                PICK_COLOR_TIMEOUT.as_secs()
            )));
        }
    };

    if !status.success() {
        let stderr = String::from_utf8_lossy(&raw_err);
        let detail = stderr.trim();
        return Err(CtlError::ColorPick(if detail.is_empty() {
            "color pick cancelled".to_string()
        } else {
            detail.to_string()
        }));
    }

    let stdout = String::from_utf8_lossy(&raw_out);
    let color = parse_niri_picked_color(&stdout)?;
    let fmt = explicit_fmt.unwrap_or_else(read_preferred_picker_format);
    let formatted = color.format(fmt);
    let hex = color.to_hex();

    dispatch_picked_color_to_shell(sock, color, &formatted).await;

    // Best-effort `wl-copy` sync offloaded to async process with timeout so Tokio reactor stays unblocked.
    if let Some(wl_copy) = resolve_strict_bin_in_path("wl-copy", env::var_os("PATH").as_deref()) {
        let mut cmd = tokio::process::Command::new(wl_copy);
        cmd.args(["--type", "text/plain;charset=utf-8"]);
        apply_ipc_env(&mut cmd, false);
        if let Ok(mut child) = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            use tokio::io::AsyncWriteExt;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = tokio::time::timeout(WL_COPY_TIMEOUT, async {
                    let _ = stdin.write_all(formatted.as_bytes()).await;
                    let _ = stdin.shutdown().await;
                })
                .await;
            }
            if !matches!(
                tokio::time::timeout(WL_COPY_TIMEOUT, child.wait()).await,
                Ok(Ok(_))
            ) {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(PICK_COLOR_REAP_GRACE, child.wait()).await;
            }
        }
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
