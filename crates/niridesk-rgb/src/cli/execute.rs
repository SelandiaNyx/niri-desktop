//! Command dispatcher and human-readable output formatters for `niridesk-rgb`.
//!
//! - **What this file owns**: [`execute_cli`], [`execute_mouse_write`], and human-readable
//!   formatters for probe discovery, ENE ARGB plans, theme sync, desktop mode lighting, and
//!   self-test reports.
//! - **Does NOT own**: CLI flag parsing (`parse.rs`), self-test suite logic (`self_test.rs`),
//!   or low-level `hidraw` packet construction.
//! - **Safety boundaries**: `dry_run` commands write zero bytes to `/dev/hidraw*`; `rgb mode`
//!   gracefully skips with zero bytes written when ARGB hardware is absent (`AGENTS.md` Rule 1).

use niridesk_design::{ColorMode, EyeCareMode};

use crate::descriptor::HidReportKind;
use crate::ene_argb::{EneArgbController, EneArgbPlan, plan_set_mode_dry_run};
use crate::error::RgbError;
use crate::hidraw::HidrawDevice;
use crate::probe::{
    AccessStatus, HidrawDeviceInfo, find_ene_ms_argb_device, find_razer_control_device,
    probe_hidraw_devices,
};
use crate::razer::{
    RAZER_VARSTORE, RazerMouseController, RazerReport, cmd_set_dpi, cmd_set_dpi_stages,
    cmd_set_idle_time, cmd_set_low_battery_threshold, cmd_set_polling_rate,
};
use crate::theme_sync::{load_active_theme_colors, resolve_theme_colors};

use super::self_test::run_self_test;
use super::types::{
    CliCommand, DesktopModeOutput, HELP_TEXT, MouseWriteOutput, SelfTestReport, ThemeSyncOutput,
};

/// Execute a parsed [`CliCommand`] and return formatted stdout text.
pub fn execute_cli(cmd: CliCommand) -> Result<String, RgbError> {
    match cmd {
        CliCommand::Help => Ok(HELP_TEXT.to_string()),
        CliCommand::Version => Ok(format!("niridesk-rgb {}", env!("CARGO_PKG_VERSION"))),
        CliCommand::SelfTest { json } => {
            let report = run_self_test();
            let text = if json {
                serde_json::to_string_pretty(&report)?
            } else {
                format_self_test_human(&report)
            };
            if report.passed {
                Ok(text)
            } else {
                Err(RgbError::Cli(format!("self-test failed:\n{text}")))
            }
        }
        CliCommand::Probe { json } => {
            let devices = probe_hidraw_devices()?;
            if json {
                Ok(serde_json::to_string_pretty(&devices)?)
            } else {
                Ok(format_probe_human(&devices))
            }
        }
        CliCommand::RgbSet {
            color,
            mode,
            brightness,
            channel,
            led_count,
            dry_run,
            json,
        } => {
            let plan = if dry_run {
                let detected_path = find_ene_ms_argb_device().ok().map(|d| d.dev_path);
                plan_set_mode_dry_run(channel, mode, color, brightness, led_count, detected_path)?
            } else {
                let dev_info = find_ene_ms_argb_device()?;
                let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
                let mut ctrl = EneArgbController::new(handle);
                ctrl.apply_mode(channel, mode, color, brightness, led_count)?
            };
            if json {
                Ok(serde_json::to_string_pretty(&plan)?)
            } else {
                Ok(format_ene_plan_human(&plan))
            }
        }
        CliCommand::RgbSyncTheme {
            mode,
            brightness,
            preset,
            include_secondary,
            dry_run,
            json,
        } => {
            let theme = match preset.as_deref() {
                Some(id) => {
                    resolve_theme_colors(Some(id), ColorMode::Dark, EyeCareMode::Standard, None)
                }
                None => load_active_theme_colors(),
            };
            let mut plans = Vec::new();
            if dry_run {
                let detected_path = find_ene_ms_argb_device().ok().map(|d| d.dev_path);
                plans.push(plan_set_mode_dry_run(
                    0,
                    mode,
                    theme.accent,
                    brightness,
                    1,
                    detected_path.clone(),
                )?);
                if include_secondary {
                    plans.push(plan_set_mode_dry_run(
                        1,
                        mode,
                        theme.secondary,
                        brightness,
                        1,
                        detected_path,
                    )?);
                }
            } else {
                let dev_info = find_ene_ms_argb_device()?;
                let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
                let mut ctrl = EneArgbController::new(handle);
                plans.push(ctrl.apply_mode(0, mode, theme.accent, brightness, 1)?);
                if include_secondary {
                    plans.push(ctrl.apply_mode(1, mode, theme.secondary, brightness, 1)?);
                }
            }
            let output = ThemeSyncOutput { theme, plans };
            if json {
                Ok(serde_json::to_string_pretty(&output)?)
            } else {
                Ok(format_theme_sync_human(&output))
            }
        }
        CliCommand::RgbModePreset {
            desktop_mode,
            channel,
            led_count,
            preset,
            dry_run,
            json,
        } => {
            let theme = match preset.as_deref() {
                Some(id) => {
                    resolve_theme_colors(Some(id), ColorMode::Dark, EyeCareMode::Standard, None)
                }
                None => load_active_theme_colors(),
            };
            let lighting = desktop_mode.lighting_preset(&theme);
            let (applied, skipped_reason, plan) = if dry_run {
                let detected_path = find_ene_ms_argb_device().ok().map(|d| d.dev_path);
                let plan = plan_set_mode_dry_run(
                    channel,
                    lighting.rgb_mode,
                    lighting.color,
                    lighting.brightness,
                    led_count,
                    detected_path,
                )?;
                (false, Some("dry-run".to_string()), plan)
            } else {
                match find_ene_ms_argb_device() {
                    Ok(dev_info) => {
                        let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
                        let mut ctrl = EneArgbController::new(handle);
                        let plan = ctrl.apply_mode(
                            channel,
                            lighting.rgb_mode,
                            lighting.color,
                            lighting.brightness,
                            led_count,
                        )?;
                        (true, None, plan)
                    }
                    // Graceful degradation (AGENTS.md Rule 1): missing ARGB hardware writes 0 bytes.
                    Err(RgbError::DeviceNotFound(msg)) => {
                        let plan = plan_set_mode_dry_run(
                            channel,
                            lighting.rgb_mode,
                            lighting.color,
                            lighting.brightness,
                            led_count,
                            None,
                        )?;
                        (false, Some(format!("hardware unavailable: {msg}")), plan)
                    }
                    Err(err) => return Err(err),
                }
            };
            let output = DesktopModeOutput {
                desktop_mode,
                lighting,
                theme,
                applied,
                skipped_reason,
                plan,
            };
            if json {
                Ok(serde_json::to_string_pretty(&output)?)
            } else {
                Ok(format_desktop_mode_human(&output))
            }
        }
        CliCommand::MouseStatus { json } => {
            let dev_info = find_razer_control_device()?;
            let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
            let mut ctrl = RazerMouseController::new(handle);
            let status = ctrl.query_status()?;
            if json {
                Ok(serde_json::to_string_pretty(&status)?)
            } else {
                Ok(format!(
                    "Razer DeathAdder V3 HyperSpeed ({})\n  Battery:    {}% (raw {}/255, {})\n  DPI:        {} x {}\n  DPI Stages: active #{} of {} ({})\n  Polling:    {} Hz\n  Sleep:      {} s\n  Low-Power:  {}% (raw 0x{:02x})",
                    status.device_path.display(),
                    status.battery.percent,
                    status.battery.raw_level,
                    if status.battery.charging {
                        "charging"
                    } else {
                        "discharging"
                    },
                    status.dpi.x,
                    status.dpi.y,
                    status.dpi_stages.active_stage,
                    status.dpi_stages.stages.len(),
                    status
                        .dpi_stages
                        .stages
                        .iter()
                        .map(|s| format!("{}x{}", s.x, s.y))
                        .collect::<Vec<_>>()
                        .join(", "),
                    status.polling_rate_hz,
                    status.idle_sleep_seconds,
                    status.low_battery_threshold.percent,
                    status.low_battery_threshold.raw,
                ))
            }
        }
        CliCommand::MouseDpi { dpi, dry_run, json } => {
            let req = cmd_set_dpi(RAZER_VARSTORE, dpi)?;
            let desc = format!("Set Razer DPI to {}x{} (VARSTORE)", dpi.x, dpi.y);
            execute_mouse_write("dpi", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_dpi(dpi).map(|_| ())
            })
        }
        CliCommand::MouseStages {
            stages,
            dry_run,
            json,
        } => {
            let req = cmd_set_dpi_stages(RAZER_VARSTORE, &stages)?;
            let desc = format!(
                "Set Razer DPI stages (active=#{}, count={})",
                stages.active_stage,
                stages.stages.len()
            );
            execute_mouse_write("stages", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_dpi_stages(&stages)
            })
        }
        CliCommand::MousePolling {
            rate,
            dry_run,
            json,
        } => {
            let req = cmd_set_polling_rate(rate);
            let desc = format!(
                "Set Razer polling rate to {} Hz (code 0x{:02x})",
                rate.as_hz(),
                rate.wire_code()
            );
            execute_mouse_write("polling", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_polling_rate(rate).map(|_| ())
            })
        }
        CliCommand::MouseSleep {
            seconds,
            dry_run,
            json,
        } => {
            let req = cmd_set_idle_time(seconds)?;
            let desc = format!("Set Razer idle sleep timeout to {seconds} s");
            execute_mouse_write("sleep", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_idle_time(seconds).map(|_| ())
            })
        }
        CliCommand::MouseLowPower {
            threshold,
            dry_run,
            json,
        } => {
            let req = cmd_set_low_battery_threshold(threshold)?;
            let desc = format!(
                "Set Razer low-battery threshold to {}% (raw 0x{:02x})",
                threshold.percent, threshold.raw
            );
            execute_mouse_write("low-power", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_low_battery_threshold(threshold).map(|_| ())
            })
        }
    }
}

fn execute_mouse_write<F>(
    action: &str,
    summary: String,
    req: &RazerReport,
    dry_run: bool,
    json: bool,
    apply: F,
) -> Result<String, RgbError>
where
    F: FnOnce(&mut RazerMouseController<HidrawDevice>) -> Result<(), RgbError>,
{
    let device_path = if dry_run {
        find_razer_control_device().ok().map(|d| d.dev_path)
    } else {
        let dev_info = find_razer_control_device()?;
        let path = dev_info.dev_path.clone();
        let handle = HidrawDevice::open_read_write(&path)?;
        let mut ctrl = RazerMouseController::new(handle);
        apply(&mut ctrl)?;
        Some(path)
    };

    let output = MouseWriteOutput {
        action: action.to_string(),
        dry_run,
        device_path,
        summary: summary.clone(),
        report: req.preview(summary),
    };

    if json {
        Ok(serde_json::to_string_pretty(&output)?)
    } else {
        let mode_tag = if output.dry_run { "[DRY-RUN] " } else { "" };
        let path_str = output
            .device_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<not detected>".into());
        Ok(format!(
            "{mode_tag}{}\n  Device: {path_str}\n  Report: tx=0x{:02x} class=0x{:02x} cmd=0x{:02x} len={} crc=0x{:02x} hidraw_buf={}B\n  Args:   {}\n  Wire90: {}",
            output.summary,
            output.report.tx_id,
            output.report.command_class,
            output.report.command_id,
            output.report.data_size,
            output.report.crc,
            output.report.hidraw_buf_len,
            output.report.args_hex,
            output.report.report_hex,
        ))
    }
}

fn format_probe_human(devices: &[HidrawDeviceInfo]) -> String {
    if devices.is_empty() {
        return "No /sys/class/hidraw devices found.".into();
    }
    let mut lines = Vec::new();
    for d in devices {
        let iface = d
            .interface_number
            .map(|n| format!("if{n}"))
            .unwrap_or_else(|| "if?".into());
        let access = match d.permissions.status {
            AccessStatus::ReadWrite => {
                if d.permissions.has_posix_acl {
                    "rw+uaccess"
                } else {
                    "rw"
                }
            }
            AccessStatus::ReadOnly => "ro",
            AccessStatus::RootOnlyNeedsUdev => "root-only (needs udev uaccess)",
            AccessStatus::MissingNode => "missing",
        };
        let name = d
            .hid_name
            .as_deref()
            .or(d.usb_product.as_deref())
            .unwrap_or("Unknown HID");
        let ctrl_tag = if d.is_control_interface {
            " [CONTROL]"
        } else {
            ""
        };
        lines.push(format!(
            "{}  {}  {}  driver={}{}  access={}  name=\"{}\"",
            d.dev_path.display(),
            d.vid_pid,
            iface,
            d.driver.as_str(),
            ctrl_tag,
            access,
            name,
        ));
        if let Some(ref desc) = d.report_descriptor {
            let summaries: Vec<String> = desc
                .reports
                .iter()
                .map(|r| {
                    let kind = match r.kind {
                        HidReportKind::Input => "IN",
                        HidReportKind::Output => "OUT",
                        HidReportKind::Feature => "FEAT",
                    };
                    format!("id=0x{:02x} {kind}:{}B", r.report_id, r.payload_bytes)
                })
                .collect();
            lines.push(format!(
                "  desc={}B numbered={} reports=[{}]",
                desc.raw_len,
                desc.uses_numbered_reports,
                summaries.join(", ")
            ));
        }
        if let Some(ref note) = d.notes {
            lines.push(format!("  note: {note}"));
        }
    }
    lines.join("\n")
}

fn format_ene_plan_human(plan: &EneArgbPlan) -> String {
    let tag = if plan.dry_run { "[DRY-RUN] " } else { "" };
    let path = plan
        .device_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<not detected>".into());
    let mut out = format!(
        "{tag}ENE MS-ARGB channel={} mode={} color={} -> effective={} (brightness {}%, leds={})\n  Device: {path}",
        plan.channel,
        plan.mode.as_str(),
        plan.requested_color,
        plan.effective_color,
        plan.brightness,
        plan.led_count
    );
    for (idx, pkt) in plan.packets.iter().enumerate() {
        out.push_str(&format!(
            "\n  Packet #{}: {} ({}B, id=0x{:02x}, cmd=0x{:02x})\n    {}",
            idx + 1,
            pkt.description,
            pkt.len,
            pkt.report_id,
            pkt.command,
            pkt.hex
        ));
    }
    out
}

fn format_theme_sync_human(out: &ThemeSyncOutput) -> String {
    let mut text = format!(
        "Theme Sync: preset={} ({} / {}) mode={} accent={} secondary={}",
        out.theme.preset_id,
        out.theme.label_en,
        out.theme.label_zh,
        out.theme.color_mode.as_str(),
        out.theme.accent_hex,
        out.theme.secondary_hex
    );
    for plan in &out.plans {
        text.push('\n');
        text.push_str(&format_ene_plan_human(plan));
    }
    text
}

fn format_desktop_mode_human(out: &DesktopModeOutput) -> String {
    let status = if out.applied {
        "applied".to_string()
    } else if let Some(ref reason) = out.skipped_reason {
        format!("skipped ({reason})")
    } else {
        "skipped".to_string()
    };
    format!(
        "Desktop Mode Lighting: {} ({}) [{}]\n  Preset: {} (accent={}, secondary={})\n{}",
        out.desktop_mode.as_str(),
        out.lighting.description,
        status,
        out.theme.preset_id,
        out.theme.accent_hex,
        out.theme.secondary_hex,
        format_ene_plan_human(&out.plan),
    )
}

fn format_self_test_human(report: &SelfTestReport) -> String {
    let mut lines = Vec::with_capacity(report.checks.len() + 1);
    for c in &report.checks {
        let icon = if c.passed { "PASS" } else { "FAIL" };
        lines.push(format!("[{icon}] {}: {}", c.name, c.detail));
    }
    lines.push(format!(
        "Self-test summary: {}/{} checks passed (0 bytes written to live hardware)",
        report.checks.iter().filter(|c| c.passed).count(),
        report.total
    ));
    lines.join("\n")
}
