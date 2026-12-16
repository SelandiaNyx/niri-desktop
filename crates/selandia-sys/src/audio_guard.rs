//! Universal PipeWire / WirePlumber High-Rate USB & Gaming Audio XRUN Guard.
//!
//! Solves two universal Linux desktop audio crackle / XRUN traps without hardcoding any headset model:
//! 1. High-sample-rate USB ALSA playback sinks (`>= 96 kHz`, e.g. `192 kHz` or `384 kHz` USB DACs/headsets)
//!    shrink PipeWire's sample-counted default USB headroom (`512` samples = `10.67 ms` @ `48 kHz`)
//!    down to `2.67 ms` (`192 kHz`) or `1.33 ms` (`384 kHz`). This module detects any `>= 96 kHz`
//!    USB playback node dynamically via `pw-dump` and scales `api.alsa.headroom` + `api.alsa.period-size`
//!    proportionally so every sample rate retains a clean `~10.67 ms` cushion while leaving standard
//!    `48 kHz` USB headsets untouched at native low latency.
//! 2. Sets a universal `pipewire-pulse` minimum floor (`512/48000` = `10.67 ms`) so Wine/Proton/Wwise
//!    game clients never request fragile `128`/`256` buffers under shader compilation load.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::system_ops::SystemOpsError;

pub const WIREPLUMBER_USB_GUARD_REL: &str = "wireplumber/wireplumber.conf.d/51-selandia-usb-audio-guard.conf";
pub const PIPEWIRE_PULSE_WINE_GUARD_REL: &str = "pipewire/pipewire-pulse.conf.d/51-selandia-wine-audio.conf";

/// Detected high-sample-rate (`>= 96 kHz`) USB ALSA playback sink requiring proportional ALSA headroom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbAudioSinkGuardInfo {
    pub node_name: String,
    pub display_name: String,
    pub hardware_rate_hz: u32,
    pub current_headroom: u32,
    pub current_period_size: u32,
    pub recommended_headroom: u32,
    pub recommended_period_size: u32,
    pub xrun_errors: u64,
}

impl UsbAudioSinkGuardInfo {
    /// Current ALSA headroom expressed in milliseconds at the device's hardware sample rate.
    pub fn current_headroom_ms(&self) -> f64 {
        f64::from(self.current_headroom) * 1000.0 / f64::from(self.hardware_rate_hz.max(1))
    }

    /// True when a `>= 96 kHz` USB sink has less than `8.0 ms` of ALSA headroom cushion.
    pub fn needs_headroom_guard(&self) -> bool {
        self.hardware_rate_hz >= 96_000 && self.current_headroom_ms() < 8.0
    }
}

/// Complete read-only snapshot of the universal audio XRUN protection state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioGuardStatus {
    pub wireplumber_guard_installed: bool,
    pub pulse_wine_guard_installed: bool,
    pub wireplumber_conf_path: PathBuf,
    pub pipewire_pulse_conf_path: PathBuf,
    pub high_rate_usb_sinks: Vec<UsbAudioSinkGuardInfo>,
    pub total_usb_xruns: u64,
}

impl AudioGuardStatus {
    pub fn is_enabled(&self) -> bool {
        self.pulse_wine_guard_installed || self.wireplumber_guard_installed
    }

    pub fn has_underbuffered_high_rate_usb(&self) -> bool {
        self.high_rate_usb_sinks
            .iter()
            .any(UsbAudioSinkGuardInfo::needs_headroom_guard)
    }
}

/// Outcome returned after enabling or disabling the universal audio XRUN guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioGuardApplyOutcome {
    pub enabled: bool,
    pub targeted_usb_sinks: usize,
    pub wireplumber_conf_written: bool,
    pub pipewire_pulse_conf_written: bool,
    pub quantum_adjusted_from_256: bool,
    pub services_restarted: bool,
}

fn xdg_config_home() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(dir)
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home).join(".config")
    } else {
        PathBuf::from("/tmp/.config")
    }
}

pub fn default_wireplumber_usb_guard_path() -> PathBuf {
    xdg_config_home().join(WIREPLUMBER_USB_GUARD_REL)
}

pub fn default_pipewire_pulse_wine_guard_path() -> PathBuf {
    xdg_config_home().join(PIPEWIRE_PULSE_WINE_GUARD_REL)
}

/// Compute proportional `(api.alsa.headroom, api.alsa.period-size)` for high-sample-rate USB sinks,
/// preserving a consistent `~10.67 ms` headroom cushion (`512 @ 48 kHz` equivalent).
/// Returns `None` for standard `<= 48 kHz` sinks so their native low latency is never inflated.
pub const fn compute_usb_headroom_for_rate(rate_hz: u32) -> Option<(u32, u32)> {
    if rate_hz < 96_000 {
        None
    } else if rate_hz <= 176_400 {
        Some((1024, 512))
    } else if rate_hz <= 256_000 {
        Some((2048, 1024))
    } else {
        Some((4096, 2048))
    }
}

fn parse_rate_value(val: &Value) -> Option<u32> {
    if let Some(n) = val.as_u64() {
        return u32::try_from(n).ok().filter(|&r| r > 0);
    }
    if let Some(obj) = val.as_object() {
        // For multi-rate USB devices (`{ "min": 44100, "max": 192000 }`), only treat as forced
        // high-rate when `min` itself is `>= 96000` (otherwise PipeWire runs at `48000`).
        if let Some(min_r) = obj.get("min").and_then(Value::as_u64) {
            return u32::try_from(min_r).ok().filter(|&r| r > 0);
        }
        if let Some(def_r) = obj.get("default").and_then(Value::as_u64) {
            return u32::try_from(def_r).ok().filter(|&r| r > 0);
        }
    }
    None
}

fn parse_fraction_denominator(raw: &str) -> Option<u32> {
    raw.split_once('/')
        .and_then(|(_, denom)| denom.trim().parse::<u32>().ok())
        .filter(|&r| r > 0)
}

fn detect_node_hardware_rate(info: &Value, props: &serde_json::Map<String, Value>) -> Option<u32> {
    // 1. Active negotiated Format parameter takes highest precedence.
    if let Some(formats) = info
        .get("params")
        .and_then(|p| p.get("Format"))
        .and_then(Value::as_array)
    {
        for fmt in formats {
            if let Some(rate) = fmt.get("rate").and_then(parse_rate_value) {
                return Some(rate);
            }
        }
    }

    // 2. EnumFormat minimum supported hardware rate (captures 192 kHz-only USB headsets even when idle).
    if let Some(enum_fmts) = info
        .get("params")
        .and_then(|p| p.get("EnumFormat"))
        .and_then(Value::as_array)
    {
        let mut min_rate: Option<u32> = None;
        for fmt in enum_fmts {
            if let Some(rate) = fmt.get("rate").and_then(parse_rate_value) {
                min_rate = Some(min_rate.map_or(rate, |prev| prev.min(rate)));
            }
        }
        if min_rate.is_some() {
            return min_rate;
        }
    }

    // 3. Fallback to `node.max-latency` fraction denominator (e.g. `"16384/192000"`).
    props
        .get("node.max-latency")
        .and_then(Value::as_str)
        .and_then(parse_fraction_denominator)
}

fn json_u32(props: &serde_json::Map<String, Value>, key: &str) -> Option<u32> {
    match props.get(key)? {
        Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

/// Parse `pw-dump` JSON output and discover all high-sample-rate (`>= 96 kHz`) USB ALSA playback sinks.
pub fn parse_pw_dump_high_rate_usb_sinks(pw_dump_json: &str) -> Vec<UsbAudioSinkGuardInfo> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(pw_dump_json) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(info) = item.get("info") else {
            continue;
        };
        let Some(props) = info.get("props").and_then(Value::as_object) else {
            continue;
        };
        if props.get("media.class").and_then(Value::as_str) != Some("Audio/Sink") {
            continue;
        }
        if props.get("device.api").and_then(Value::as_str) != Some("alsa") {
            continue;
        }
        let is_usb = props.get("device.bus").and_then(Value::as_str) == Some("usb")
            || props
                .get("node.name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.starts_with("alsa_output.usb-"));
        if !is_usb {
            continue;
        }
        let Some(node_name) = props
            .get("node.name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(hw_rate) = detect_node_hardware_rate(info, props) else {
            continue;
        };
        let Some((rec_headroom, rec_period)) = compute_usb_headroom_for_rate(hw_rate) else {
            continue;
        };
        let display_name = props
            .get("node.nick")
            .or_else(|| props.get("alsa.card_name"))
            .or_else(|| props.get("node.description"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(node_name)
            .to_string();

        let current_headroom = json_u32(props, "api.alsa.headroom").unwrap_or(512);
        let current_period_size = json_u32(props, "api.alsa.period-size").unwrap_or(512);

        out.push(UsbAudioSinkGuardInfo {
            node_name: node_name.to_string(),
            display_name,
            hardware_rate_hz: hw_rate,
            current_headroom,
            current_period_size,
            recommended_headroom: rec_headroom,
            recommended_period_size: rec_period,
            xrun_errors: 0,
        });
    }

    out.sort_by(|a, b| a.node_name.cmp(&b.node_name));
    out
}

/// Parse the latest batch snapshot from `pw-top -b -n 2` and return `node_name -> ERR` count.
pub fn parse_pw_top_xrun_errors(pw_top_batch: &str) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    for line in pw_top_batch.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Each `pw-top -b` refresh starts with a header line `S   ID  QUANT ...`.
        if trimmed.starts_with("S ") && trimmed.contains("QUANT") && trimmed.contains("ERR") {
            map.clear();
            continue;
        }
        let toks: Vec<&str> = trimmed.split_whitespace().collect();
        // Format: S ID QUANT RATE WAIT BUSY W/Q B/Q ERR [FORMAT_TOKENS...] NAME
        if toks.len() < 10 {
            continue;
        }
        let Ok(err_cnt) = toks[8].parse::<u64>() else {
            continue;
        };
        if let Some(name) = toks.last().copied().filter(|n| !n.is_empty()) {
            map.insert(name.to_string(), err_cnt);
        }
    }
    map
}

fn escape_spa_json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\0' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Render WirePlumber 0.5+ SPA-JSON drop-in targeting ONLY the detected high-rate (`>= 96 kHz`)
/// USB playback nodes with rate-proportional `api.alsa.headroom` and `api.alsa.period-size`.
/// Never emits `api.alsa.disable-batch = true` (unsafe on USB `SYNC` endpoints).
pub fn render_wireplumber_usb_guard_conf(sinks: &[UsbAudioSinkGuardInfo]) -> String {
    let mut out = String::from(
        "# Managed by Selandia Studio — Universal High-Rate USB Audio Headroom Guard\n\
         # Scales ALSA headroom proportionally for >= 96 kHz USB sinks (~10.67 ms cushion)\n\
         # while leaving standard 48 kHz USB headsets untouched at native low latency.\n\
         monitor.alsa.rules = [\n",
    );

    for (idx, sink) in sinks.iter().enumerate() {
        let escaped_name = escape_spa_json_string(&sink.node_name);
        out.push_str("  {\n");
        out.push_str("    matches = [\n");
        out.push_str("      {\n");
        out.push_str(&format!("        node.name = \"{escaped_name}\"\n"));
        out.push_str("      }\n");
        out.push_str("    ]\n");
        out.push_str("    actions = {\n");
        out.push_str("      update-props = {\n");
        out.push_str(&format!(
            "        api.alsa.period-size = {}\n",
            sink.recommended_period_size
        ));
        out.push_str(&format!(
            "        api.alsa.headroom = {}\n",
            sink.recommended_headroom
        ));
        out.push_str("      }\n");
        out.push_str("    }\n");
        if idx + 1 < sinks.len() {
            out.push_str("  },\n");
        } else {
            out.push_str("  }\n");
        }
    }

    out.push_str("]\n");
    out
}

/// Render universal `pipewire-pulse` drop-in setting a safe `512/48000` (`10.67 ms`) minimum floor
/// for Wine/Proton/game PulseAudio clients without affecting native PipeWire/JACK apps.
pub fn render_pipewire_pulse_wine_guard_conf() -> String {
    "# Managed by Selandia Studio — Universal Wine/Proton/Game PipeWire-Pulse Buffer Floor\n\
     # Prevents PulseAudio clients (e.g. Wine/Wwise) from requesting fragile 128/256 quanta\n\
     # under heavy GPU/shader compilation load while keeping latency at ~10.67 ms.\n\
     pulse.properties = {\n\
       pulse.min.req     = 512/48000\n\
       pulse.min.quantum = 512/48000\n\
     }\n"
    .to_string()
}

fn atomic_write_conf(path: &Path, content: &str) -> Result<(), SystemOpsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("conf.tmp.{}", std::process::id()));
    fs::write(&tmp, content.as_bytes())?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644));
    fs::rename(&tmp, path)?;
    Ok(())
}

async fn run_cmd_stdout_timeout(program: &str, args: &[&str], timeout_secs: u64) -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() && out.stdout.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Read-only probe of current PipeWire high-rate USB sinks, XRUN counters, and Selandia guard files.
pub async fn probe_audio_xrun_guard_status() -> AudioGuardStatus {
    let xdg = xdg_config_home();
    let wp_path = xdg.join(WIREPLUMBER_USB_GUARD_REL);
    let pulse_path = xdg.join(PIPEWIRE_PULSE_WINE_GUARD_REL);

    let (dump_opt, top_opt) = tokio::join!(
        run_cmd_stdout_timeout("pw-dump", &[], 3),
        run_cmd_stdout_timeout("pw-top", &["-b", "-n", "2"], 3),
    );

    let mut sinks = dump_opt
        .as_deref()
        .map(parse_pw_dump_high_rate_usb_sinks)
        .unwrap_or_default();

    let xruns = top_opt
        .as_deref()
        .map(parse_pw_top_xrun_errors)
        .unwrap_or_default();

    let mut total_usb_xruns = 0_u64;
    for sink in &mut sinks {
        if let Some(&err_cnt) = xruns.get(&sink.node_name) {
            sink.xrun_errors = err_cnt;
            total_usb_xruns = total_usb_xruns.saturating_add(err_cnt);
        }
    }

    AudioGuardStatus {
        wireplumber_guard_installed: wp_path.is_file(),
        pulse_wine_guard_installed: pulse_path.is_file(),
        wireplumber_conf_path: wp_path,
        pipewire_pulse_conf_path: pulse_path,
        high_rate_usb_sinks: sinks,
        total_usb_xruns,
    }
}

/// Pure filesystem writer/remover for isolated testing and production execution.
pub fn write_audio_xrun_guard_files_in(
    enable: bool,
    xdg_config_dir: &Path,
    high_rate_sinks: &[UsbAudioSinkGuardInfo],
) -> Result<(bool, bool), SystemOpsError> {
    let wp_path = xdg_config_dir.join(WIREPLUMBER_USB_GUARD_REL);
    let pulse_path = xdg_config_dir.join(PIPEWIRE_PULSE_WINE_GUARD_REL);

    if !enable {
        if wp_path.is_file() {
            fs::remove_file(&wp_path)?;
        }
        if pulse_path.is_file() {
            fs::remove_file(&pulse_path)?;
        }
        return Ok((false, false));
    }

    let wp_written = if high_rate_sinks.is_empty() {
        if wp_path.is_file() {
            fs::remove_file(&wp_path)?;
        }
        false
    } else {
        let wp_conf = render_wireplumber_usb_guard_conf(high_rate_sinks);
        atomic_write_conf(&wp_path, &wp_conf)?;
        true
    };

    let pulse_conf = render_pipewire_pulse_wine_guard_conf();
    atomic_write_conf(&pulse_path, &pulse_conf)?;
    Ok((wp_written, true))
}

/// Enable or disable the universal high-rate USB & Wine/Proton audio XRUN guard,
/// lifting any fragile `force-quantum = 256` lock to `512` and reloading user PipeWire/WirePlumber.
pub async fn apply_audio_xrun_guard(enable: bool) -> Result<AudioGuardApplyOutcome, SystemOpsError> {
    let status = probe_audio_xrun_guard_status().await;
    let xdg = xdg_config_home();
    let sinks = status.high_rate_usb_sinks.clone();

    let (wp_written, pulse_written) = tokio::task::spawn_blocking(move || {
        write_audio_xrun_guard_files_in(enable, &xdg, &sinks)
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    // If enabling and PipeWire is currently force-locked at fragile 256, raise to safe 512.
    let mut quantum_adjusted_from_256 = false;
    if enable
        && let Some(meta) = run_cmd_stdout_timeout("pw-metadata", &["-n", "settings"], 3).await
        && meta.contains("key:'clock.force-quantum' value:'256'")
    {
        let ok = tokio::time::timeout(
            Duration::from_secs(3),
            Command::new("pw-metadata")
                .args(["-n", "settings", "0", "clock.force-quantum", "512"])
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .status(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|s| s.success());
        quantum_adjusted_from_256 = ok;
    }

    // Reload WirePlumber & PipeWire-Pulse cleanly in user session (never requires root).
    let services_restarted = tokio::time::timeout(
        Duration::from_secs(8),
        Command::new("systemctl")
            .args([
                "--user",
                "restart",
                "wireplumber.service",
                "pipewire-pulse.service",
            ])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .status(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .is_some_and(|s| s.success());

    Ok(AudioGuardApplyOutcome {
        enabled: enable,
        targeted_usb_sinks: if enable {
            status.high_rate_usb_sinks.len()
        } else {
            0
        },
        wireplumber_conf_written: wp_written,
        pipewire_pulse_conf_written: pulse_written,
        quantum_adjusted_from_256,
        services_restarted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proportional_usb_headroom_scales_across_all_sample_rates() {
        assert_eq!(compute_usb_headroom_for_rate(44_100), None);
        assert_eq!(compute_usb_headroom_for_rate(48_000), None);
        assert_eq!(compute_usb_headroom_for_rate(96_000), Some((1024, 512)));
        assert_eq!(compute_usb_headroom_for_rate(192_000), Some((2048, 1024)));
        assert_eq!(compute_usb_headroom_for_rate(384_000), Some((4096, 2048)));
    }

    #[test]
    fn pw_dump_parser_detects_high_rate_usb_sinks_and_ignores_48k_or_pci() {
        let sample = r#"[
          {
            "id": 34,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "device.api": "alsa",
                "device.bus": "usb",
                "node.name": "alsa_output.usb-Generic_HiRes_DAC-00.analog-stereo",
                "node.nick": "Generic HiRes DAC",
                "api.alsa.headroom": 512,
                "api.alsa.period-size": 512,
                "node.max-latency": "16384/192000"
              },
              "params": {
                "EnumFormat": [
                  { "mediaType": "audio", "rate": 192000 }
                ]
              }
            }
          },
          {
            "id": 35,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "device.api": "alsa",
                "device.bus": "usb",
                "node.name": "alsa_output.usb-Standard_48k_Headset-00.analog-stereo",
                "node.nick": "Standard 48k Headset",
                "api.alsa.headroom": 512,
                "api.alsa.period-size": 512
              },
              "params": {
                "EnumFormat": [
                  { "mediaType": "audio", "rate": { "min": 44100, "max": 192000 } }
                ]
              }
            }
          },
          {
            "id": 43,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "device.api": "alsa",
                "device.bus": "pci",
                "node.name": "alsa_output.pci-0000_04_00.0.hdmi-stereo"
              },
              "params": {
                "EnumFormat": [
                  { "mediaType": "audio", "rate": 192000 }
                ]
              }
            }
          }
        ]"#;

        let sinks = parse_pw_dump_high_rate_usb_sinks(sample);
        assert_eq!(sinks.len(), 1);
        assert_eq!(
            sinks[0].node_name,
            "alsa_output.usb-Generic_HiRes_DAC-00.analog-stereo"
        );
        assert_eq!(sinks[0].hardware_rate_hz, 192_000);
        assert_eq!(sinks[0].recommended_headroom, 2048);
        assert_eq!(sinks[0].recommended_period_size, 1024);
        assert!(sinks[0].needs_headroom_guard());
        assert!((sinks[0].current_headroom_ms() - 2.666).abs() < 0.05);
    }

    #[test]
    fn pw_top_parser_uses_latest_batch_snapshot_only() {
        let sample = "\
S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME
R   34    256  48000  21.2us  13.4us  0.00  0.00   12   S32LE 2 192000 alsa_output.usb-Test-00.analog-stereo
S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME
R   34    512  48000  18.0us  11.0us  0.00  0.00  597   S32LE 2 192000 alsa_output.usb-Test-00.analog-stereo
R   78    512  48000   8.6us   9.4us  0.00  0.00    0    S16LE 2 48000  + Waydroid
";
        let errs = parse_pw_top_xrun_errors(sample);
        assert_eq!(
            errs.get("alsa_output.usb-Test-00.analog-stereo").copied(),
            Some(597)
        );
        assert_eq!(errs.get("Waydroid").copied(), Some(0));
    }

    #[test]
    fn guard_conf_render_and_atomic_lifecycle_work_in_isolated_temp_xdg() {
        let tmp = std::env::temp_dir().join(format!(
            "selandia-audio-guard-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let sink = UsbAudioSinkGuardInfo {
            node_name: "alsa_output.usb-Vendor_DAC-00.analog-stereo".into(),
            display_name: "Vendor DAC".into(),
            hardware_rate_hz: 192_000,
            current_headroom: 512,
            current_period_size: 512,
            recommended_headroom: 2048,
            recommended_period_size: 1024,
            xrun_errors: 42,
        };

        let (wp_w, pulse_w) = write_audio_xrun_guard_files_in(true, &tmp, &[sink]).unwrap();
        assert!(wp_w && pulse_w);

        let wp_txt = fs::read_to_string(tmp.join(WIREPLUMBER_USB_GUARD_REL)).unwrap();
        assert!(wp_txt.contains("monitor.alsa.rules = ["));
        assert!(wp_txt.contains("api.alsa.headroom = 2048"));
        assert!(wp_txt.contains("api.alsa.period-size = 1024"));
        assert!(!wp_txt.contains("disable-batch"));

        let pulse_txt = fs::read_to_string(tmp.join(PIPEWIRE_PULSE_WINE_GUARD_REL)).unwrap();
        assert!(pulse_txt.contains("pulse.min.req     = 512/48000"));
        assert!(pulse_txt.contains("pulse.min.quantum = 512/48000"));

        let (wp_off, pulse_off) = write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap();
        assert!(!wp_off && !pulse_off);
        assert!(!tmp.join(WIREPLUMBER_USB_GUARD_REL).exists());
        assert!(!tmp.join(PIPEWIRE_PULSE_WINE_GUARD_REL).exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
