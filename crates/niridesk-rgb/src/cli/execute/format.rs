//! Pure human-readable output formatters for `niridesk-rgb` CLI commands.
//!
//! - **What this file owns**: Text rendering for `probe`, ENE ARGB plans, `rgb sync-theme`,
//!   `rgb mode`, `mouse status`, mouse write previews, and `--self-test` reports.
//! - **Does NOT own**: Device discovery, `hidraw` I/O, JSON serialization, or command dispatch.
//! - **Safety boundaries**: Strictly pure functions over borrowed data; zero filesystem or
//!   hardware access.

use crate::descriptor::HidReportKind;
use crate::ene_argb::EneArgbPlan;
use crate::probe::{AccessStatus, HidrawDeviceInfo};
use crate::razer::MouseStatus;

use super::super::sanitize::{MAX_DISPLAY_TEXT_CHARS, sanitize_cli_text};
use super::super::types::{DesktopModeOutput, MouseWriteOutput, SelfTestReport, ThemeSyncOutput};

fn disp(raw: &str) -> String {
    sanitize_cli_text(raw, MAX_DISPLAY_TEXT_CHARS)
}

/// Format `probe` results as a human-readable device inventory.
pub(super) fn format_probe_human(devices: &[HidrawDeviceInfo]) -> String {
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
            .filter(|s| !s.trim().is_empty())
            .or_else(|| d.usb_product.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or("Unknown HID");
        let ctrl_tag = if d.is_control_interface {
            " [CONTROL]"
        } else {
            ""
        };
        lines.push(format!(
            "{}  {}  {}  driver={}{}  access={}  name=\"{}\"",
            disp(&d.dev_path.display().to_string()),
            disp(&d.vid_pid),
            iface,
            d.driver.as_str(),
            ctrl_tag,
            access,
            disp(name),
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
            lines.push(format!("  note: {}", disp(note)));
        }
    }
    lines.join("\n")
}

/// Format an ENE MS-ARGB plan and its framed 65-byte packet previews.
pub(super) fn format_ene_plan_human(plan: &EneArgbPlan) -> String {
    let tag = if plan.dry_run { "[DRY-RUN] " } else { "" };
    let path = plan
        .device_path
        .as_ref()
        .map(|p| disp(&p.display().to_string()))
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
            disp(&pkt.description),
            pkt.len,
            pkt.report_id,
            pkt.command,
            disp(&pkt.hex)
        ));
    }
    out
}

/// Format `rgb sync-theme` summary header followed by each channel plan.
pub(super) fn format_theme_sync_human(out: &ThemeSyncOutput) -> String {
    let mut text = format!(
        "Theme Sync: preset={} ({} / {}) mode={} accent={} secondary={}",
        disp(&out.theme.preset_id),
        disp(&out.theme.label_en),
        disp(&out.theme.label_zh),
        out.theme.color_mode.as_str(),
        disp(&out.theme.accent_hex),
        disp(&out.theme.secondary_hex)
    );
    for plan in &out.plans {
        text.push('\n');
        text.push_str(&format_ene_plan_human(plan));
    }
    text
}

/// Format `rgb mode` desktop lighting status and underlying ENE plan.
pub(super) fn format_desktop_mode_human(out: &DesktopModeOutput) -> String {
    let status = if out.applied {
        "applied".to_string()
    } else if let Some(ref reason) = out.skipped_reason {
        format!("skipped ({})", disp(reason))
    } else {
        "skipped".to_string()
    };
    format!(
        "Desktop Mode Lighting: {} ({}) [{}]\n  Preset: {} (accent={}, secondary={})\n{}",
        out.desktop_mode.as_str(),
        disp(&out.lighting.description),
        status,
        disp(&out.theme.preset_id),
        disp(&out.theme.accent_hex),
        disp(&out.theme.secondary_hex),
        format_ene_plan_human(&out.plan),
    )
}

/// Format live `mouse status` telemetry for Razer DeathAdder V3 HyperSpeed.
pub(super) fn format_mouse_status_human(status: &MouseStatus) -> String {
    format!(
        "Razer DeathAdder V3 HyperSpeed ({})\n  Battery:    {}% (raw {}/255, {})\n  DPI:        {} x {}\n  DPI Stages: active #{} of {} ({})\n  Polling:    {} Hz\n  Sleep:      {} s\n  Low-Power:  {}% (raw 0x{:02x})",
        disp(&status.device_path.display().to_string()),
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
    )
}

/// Format a Razer mutating command result or `[DRY-RUN]` wire report preview.
pub(super) fn format_mouse_write_human(output: &MouseWriteOutput) -> String {
    let mode_tag = if output.dry_run { "[DRY-RUN] " } else { "" };
    let path_str = output
        .device_path
        .as_ref()
        .map(|p| disp(&p.display().to_string()))
        .unwrap_or_else(|| "<not detected>".into());
    format!(
        "{mode_tag}{}\n  Device: {path_str}\n  Report: tx=0x{:02x} class=0x{:02x} cmd=0x{:02x} len={} crc=0x{:02x} hidraw_buf={}B\n  Args:   {}\n  Wire90: {}",
        disp(&output.summary),
        output.report.tx_id,
        output.report.command_class,
        output.report.command_id,
        output.report.data_size,
        output.report.crc,
        output.report.hidraw_buf_len,
        disp(&output.report.args_hex),
        disp(&output.report.report_hex),
    )
}

/// Format `--self-test` results with pass/fail markers and summary count.
pub(super) fn format_self_test_human(report: &SelfTestReport) -> String {
    let mut lines = Vec::with_capacity(report.checks.len() + 1);
    for c in &report.checks {
        let icon = if c.passed { "PASS" } else { "FAIL" };
        lines.push(format!("[{icon}] {}: {}", disp(&c.name), disp(&c.detail)));
    }
    lines.push(format!(
        "Self-test summary: {}/{} checks passed (0 bytes written to live hardware)",
        report.checks.iter().filter(|c| c.passed).count(),
        report.total
    ));
    lines.join("\n")
}
