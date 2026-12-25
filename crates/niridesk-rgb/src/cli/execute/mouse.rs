//! Razer mouse command execution (`mouse status`, `dpi`, `stages`, `polling`, `sleep`, `low-power`).
//!
//! - **What this file owns**: Read-only telemetry queries and dry-run/live dispatch for Razer
//!   DeathAdder V3 HyperSpeed onboard VARSTORE/power commands.
//! - **Does NOT own**: Report framing (`crate::razer`), device discovery (`crate::probe`),
//!   human-readable text rendering (`super::format`), or CLI flag parsing (`super::super::parse`).
//! - **Safety boundaries**: When `opts.dry_run` is true, zero bytes are sent to `/dev/hidraw*`
//!   and missing hardware only sets `device_path = None` instead of failing.

use crate::error::RgbError;
use crate::hidraw::HidrawDevice;
use crate::probe::find_razer_control_device;
use crate::razer::{
    DpiPair, DpiStages, LowBatteryThreshold, PollingRate, RAZER_VARSTORE, RazerMouseController,
    RazerReport, cmd_set_dpi, cmd_set_dpi_stages, cmd_set_idle_time, cmd_set_low_battery_threshold,
    cmd_set_polling_rate,
};

use super::super::types::MouseWriteOutput;
use super::OutputOpts;
use super::format::{format_mouse_status_human, format_mouse_write_human};

/// Execute `mouse status` against the live Razer control interface.
pub(super) fn execute_mouse_status(json: bool) -> Result<String, RgbError> {
    let dev_info = find_razer_control_device()?;
    let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
    let mut ctrl = RazerMouseController::new(handle);
    let status = ctrl.query_status()?;
    if json {
        Ok(serde_json::to_string_pretty(&status)?)
    } else {
        Ok(format_mouse_status_human(&status))
    }
}

/// Execute `mouse dpi`.
pub(super) fn execute_mouse_dpi(dpi: DpiPair, opts: OutputOpts) -> Result<String, RgbError> {
    let req = cmd_set_dpi(RAZER_VARSTORE, dpi)?;
    let desc = format!("Set Razer DPI to {}x{} (VARSTORE)", dpi.x, dpi.y);
    execute_mouse_write("dpi", desc, &req, opts, |ctrl| {
        ctrl.set_dpi(dpi).map(|_| ())
    })
}

/// Execute `mouse stages`.
pub(super) fn execute_mouse_stages(stages: &DpiStages, opts: OutputOpts) -> Result<String, RgbError> {
    let req = cmd_set_dpi_stages(RAZER_VARSTORE, stages)?;
    let desc = format!(
        "Set Razer DPI stages (active=#{}, count={})",
        stages.active_stage,
        stages.stages.len()
    );
    execute_mouse_write("stages", desc, &req, opts, |ctrl| {
        ctrl.set_dpi_stages(stages)
    })
}

/// Execute `mouse polling`.
pub(super) fn execute_mouse_polling(
    rate: PollingRate,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let req = cmd_set_polling_rate(rate);
    let desc = format!(
        "Set Razer polling rate to {} Hz (code 0x{:02x})",
        rate.as_hz(),
        rate.wire_code()
    );
    execute_mouse_write("polling", desc, &req, opts, |ctrl| {
        ctrl.set_polling_rate(rate).map(|_| ())
    })
}

/// Execute `mouse sleep`.
pub(super) fn execute_mouse_sleep(seconds: u16, opts: OutputOpts) -> Result<String, RgbError> {
    let req = cmd_set_idle_time(seconds)?;
    let desc = format!("Set Razer idle sleep timeout to {seconds} s");
    execute_mouse_write("sleep", desc, &req, opts, |ctrl| {
        ctrl.set_idle_time(seconds).map(|_| ())
    })
}

/// Execute `mouse low-power`.
pub(super) fn execute_mouse_low_power(
    threshold: LowBatteryThreshold,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let req = cmd_set_low_battery_threshold(threshold)?;
    let desc = format!(
        "Set Razer low-battery threshold to {}% (raw 0x{:02x})",
        threshold.percent, threshold.raw
    );
    execute_mouse_write("low-power", desc, &req, opts, |ctrl| {
        ctrl.set_low_battery_threshold(threshold).map(|_| ())
    })
}

/// Run a mutating Razer command or build its dry-run wire preview without opening hardware.
fn execute_mouse_write<F>(
    action: &str,
    summary: String,
    req: &RazerReport,
    opts: OutputOpts,
    apply: F,
) -> Result<String, RgbError>
where
    F: FnOnce(&mut RazerMouseController<HidrawDevice>) -> Result<(), RgbError>,
{
    let device_path = if opts.dry_run {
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
        dry_run: opts.dry_run,
        device_path,
        summary: summary.clone(),
        report: req.preview(summary),
    };

    if opts.json {
        Ok(serde_json::to_string_pretty(&output)?)
    } else {
        Ok(format_mouse_write_human(&output))
    }
}
