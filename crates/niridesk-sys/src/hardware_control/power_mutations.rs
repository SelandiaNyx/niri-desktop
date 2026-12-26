//! Validated Polkit mutators for `systemd-logind` power/lid policies, laptop battery charge
//! limits, `zram-generator` drop-in, RGB udev rules, and allowlisted maintenance units.
//!
//! - **What this file owns**: Config renderers, strict validators (`validate_battery_name`,
//!   `validate_zram_size_expr`), Polkit argv builders, and rollback-capable `pkexec` runners.
//! - **Explicitly does NOT touch**: Read-only probing (`power_probe.rs`), `hwmon`, or USB autosuspend.
//! - **Safety boundary**: Reload failures roll back the previous drop-in and propagate errors
//!   truthfully; unit toggling is strictly restricted to [`ALLOWED_MAINTENANCE_UNITS`].

use std::path::Path;

use super::power_probe::{
    BATTERY_THRESHOLD_TMPFILES_PATH, LOGIND_POWER_DROPIN_PATH, POWER_SUPPLY_ROOT, PowerKeyAction,
    ZRAM_GENERATOR_DROPIN_PATH,
};
use crate::deep_kernel::{
    backup_etc_file_if_readable, is_bidi_or_control, run_pkexec_sync, sanitize_error_token,
};
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};

/// Strictly allowlisted system maintenance units controllable via Polkit.
pub const ALLOWED_MAINTENANCE_UNITS: &[&str] =
    &["systemd-oomd.service", "fstrim.timer", "earlyoom.service"];

const ALLOWED_ZRAM_ALGOS: &[&str] = &["zstd", "lz4", "lzo-rle"];

// Reload failures must propagate rather than being silenced via `|| true` so Studio surfaces errors truthfully.
pub(super) const LOGIND_APPLY_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; }; \
trap cleanup EXIT; \
if [ -L \"$2\" ]; then echo \"refusing symlink target: $2\" >&2; exit 1; fi; \
if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
install -Dm0644 \"$1\" \"$2\"; \
if systemctl is-active --quiet systemd-logind.service; then \
  if ! systemctl reload systemd-logind.service; then \
    if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
    exit 1; \
  fi; \
fi";
pub(super) const BATTERY_THRESHOLD_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; }; \
trap cleanup EXIT; \
if [ -L \"$2\" ]; then echo \"refusing symlink target: $2\" >&2; exit 1; fi; \
if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
install -Dm0644 \"$1\" \"$2\"; \
if ! systemd-tmpfiles --create \"$2\"; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  exit 1; \
fi";
pub(super) const ZRAM_APPLY_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; }; \
trap cleanup EXIT; \
if [ -L \"$2\" ]; then echo \"refusing symlink target: $2\" >&2; exit 1; fi; \
if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
install -Dm0644 \"$1\" \"$2\"; \
if ! (systemctl daemon-reload && systemctl restart systemd-zram-setup@zram0.service); then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  systemctl daemon-reload || true; \
  exit 1; \
fi";

/// Render `/etc/systemd/logind.conf.d/50-niridesk-power.conf`.
pub fn render_logind_power_dropin(
    power_key: PowerKeyAction,
    lid_switch: PowerKeyAction,
) -> String {
    format!(
        "# Managed by NiriDesk Studio · Power Key & Laptop Lid Policy\n\
         [Login]\n\
         HandlePowerKey={}\n\
         HandleLidSwitch={}\n",
        power_key.as_logind_value(),
        lid_switch.as_logind_value()
    )
}

/// Build validated `pkexec` argv for installing `/etc/systemd/logind.conf.d/50-niridesk-power.conf`
/// and reloading `systemd-logind` cleanly without terminating active Wayland sessions.
pub fn build_logind_power_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        LOGIND_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-logind-power".to_string(),
        staged_path.to_string_lossy().into_owned(),
        LOGIND_POWER_DROPIN_PATH.to_string(),
    ])
}

/// Apply `systemd-logind` power-key and lid-switch policies via Polkit drop-in.
pub fn apply_logind_power_policy_via_polkit(
    power_key: PowerKeyAction,
    lid_switch: PowerKeyAction,
) -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed(
            "install is unavailable".into(),
        ));
    }
    let rendered = render_logind_power_dropin(power_key, lid_switch);
    validate_ini_or_conf_text(&rendered)?;
    backup_etc_file_if_readable(
        Path::new(LOGIND_POWER_DROPIN_PATH),
        "etc.logind_power_dropin",
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_logind_power_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

/// Strictly validate a Linux battery power_supply identifier (`CMB0`, `BATT`, `BAT0`, `sbs-*`, etc.).
pub fn validate_battery_name(battery_name: &str) -> Result<String, SystemOpsError> {
    let clean = battery_name.trim();
    if clean.is_empty()
        || clean.len() > 32
        || clean.starts_with('-')
        || clean.contains("..")
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid battery name '{}' (expected [A-Za-z0-9_-]{{1,32}})",
            sanitize_error_token(battery_name, 32)
        )));
    }
    Ok(clean.to_string())
}

/// Render `/etc/tmpfiles.d/98-niridesk-battery-threshold.conf` clamping `end_percent` into `50..=100`.
///
/// Uses `w-` so machines without that battery or sysfs attribute ignore safely at boot.
pub fn render_battery_threshold_tmpfiles_conf(
    battery_name: &str,
    sysfs_attr: &str,
    end_percent: u8,
) -> Result<String, SystemOpsError> {
    let clean_bat = validate_battery_name(battery_name)?;
    if !matches!(
        sysfs_attr,
        "charge_control_end_threshold" | "charge_stop_threshold"
    ) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported battery threshold sysfs attribute '{}'",
            sanitize_error_token(sysfs_attr, 48)
        )));
    }
    let clamped = end_percent.clamp(50, 100);
    Ok(format!(
        "# Managed by NiriDesk Studio · Laptop Battery Charge Limit\n\
         w- /sys/class/power_supply/{clean_bat}/{sysfs_attr} - - - - {clamped}\n"
    ))
}

/// Build validated `pkexec` argv for persisting and immediately applying the battery threshold.
pub fn build_battery_threshold_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        BATTERY_THRESHOLD_PKEXEC_SCRIPT.to_string(),
        "niridesk-battery-threshold".to_string(),
        staged_path.to_string_lossy().into_owned(),
        BATTERY_THRESHOLD_TMPFILES_PATH.to_string(),
    ])
}

/// Set and persist a laptop battery charge stop threshold (`50..=100%`) via sysfs + `tmpfiles.d`.
pub fn set_battery_charge_threshold_via_polkit(
    battery_name: &str,
    end_percent: u8,
) -> Result<(), SystemOpsError> {
    let clean_bat = validate_battery_name(battery_name)?;
    if !ensure_command_available("install") || !ensure_command_available("systemd-tmpfiles") {
        return Err(SystemOpsError::CommandFailed(
            "install or systemd-tmpfiles is unavailable".into(),
        ));
    }

    let bat_dir = Path::new(POWER_SUPPLY_ROOT).join(&clean_bat);
    let sysfs_attr = if bat_dir.join("charge_control_end_threshold").exists() {
        "charge_control_end_threshold"
    } else if bat_dir.join("charge_stop_threshold").exists() {
        "charge_stop_threshold"
    } else {
        return Err(SystemOpsError::CommandFailed(format!(
            "battery '{clean_bat}' does not expose a charge threshold sysfs attribute"
        )));
    };

    let rendered = render_battery_threshold_tmpfiles_conf(&clean_bat, sysfs_attr, end_percent)?;
    backup_etc_file_if_readable(
        Path::new(BATTERY_THRESHOLD_TMPFILES_PATH),
        "etc.battery_threshold",
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_battery_threshold_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

fn validate_zram_size_expr(size_expr: &str) -> Result<String, SystemOpsError> {
    let clean = size_expr.trim();
    if clean.is_empty() || clean.len() > 64 {
        return Err(SystemOpsError::Validation(
            "zram-size must be 1..=64 characters".into(),
        ));
    }
    if let Ok(mib) = clean.parse::<u32>() {
        if !(256..=262_144).contains(&mib) {
            return Err(SystemOpsError::Validation(format!(
                "numeric zram-size '{mib}' MiB out of safe range (expected 256..=262144)"
            )));
        }
        return Ok(clean.to_string());
    }

    // Validate symbolic `ram`-based `zram-generator` arithmetic expressions strictly.
    let mut depth: i32 = 0;
    let mut chars = clean.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch.is_ascii_alphabetic() {
            let mut end = idx + ch.len_utf8();
            while let Some(&(_, next_ch)) = chars.peek() {
                if next_ch.is_ascii_alphabetic() {
                    end += next_ch.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            let word = &clean[idx..end];
            if !matches!(word, "ram" | "min" | "max") {
                return Err(SystemOpsError::Validation(format!(
                    "disallowed identifier '{}' in zram-size expression",
                    sanitize_error_token(word, 32)
                )));
            }
        } else if ch.is_ascii_digit()
            || matches!(ch, ' ' | '+' | '-' | '*' | '/' | ',' | '(' | ')')
        {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth -= 1;
                if depth < 0 {
                    return Err(SystemOpsError::Validation(
                        "unbalanced parentheses in zram-size expression".into(),
                    ));
                }
            }
        } else {
            return Err(SystemOpsError::Validation(format!(
                "disallowed character '{}' in zram-size expression",
                if is_bidi_or_control(ch) {
                    "control/bidi".to_string()
                } else {
                    ch.to_string()
                }
            )));
        }
    }
    if depth != 0 || !clean.contains("ram") {
        return Err(SystemOpsError::Validation(
            "zram-size expression must have balanced parentheses and reference 'ram'".into(),
        ));
    }
    Ok(clean.to_string())
}

/// Validate `size_expr` and `algo` (`zstd` | `lz4` | `lzo-rle`) and render
/// `/etc/systemd/zram-generator.conf`.
pub fn render_zram_generator_conf(size_expr: &str, algo: &str) -> Result<String, SystemOpsError> {
    let clean_expr = validate_zram_size_expr(size_expr)?;
    let clean_algo = algo.trim();
    if !ALLOWED_ZRAM_ALGOS.contains(&clean_algo) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported ZRAM compression algorithm '{}' (expected zstd, lz4, or lzo-rle)",
            sanitize_error_token(clean_algo, 32)
        )));
    }
    Ok(format!(
        "# Managed by NiriDesk Studio · ZRAM Compressed Swap Generator\n\
         [zram0]\n\
         zram-size = {clean_expr}\n\
         compression-algorithm = {clean_algo}\n\
         swap-priority = 100\n\
         fs-type = swap\n"
    ))
}

/// Build validated `pkexec` argv for installing `/etc/systemd/zram-generator.conf.d/50-niridesk.conf`
/// and reloading `systemd` generators + `systemd-zram-setup@zram0.service`.
pub fn build_zram_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        ZRAM_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-zram-apply".to_string(),
        staged_path.to_string_lossy().into_owned(),
        ZRAM_GENERATOR_DROPIN_PATH.to_string(),
    ])
}

/// Install the isolated drop-in `/etc/systemd/zram-generator.conf.d/50-niridesk.conf`, reload
/// systemd generators, and restart `systemd-zram-setup@zram0.service` via Polkit (propagating
/// reload errors and rolling back on failure).
pub fn apply_zram_config_via_polkit(size_expr: &str, algo: &str) -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") || !ensure_command_available("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "install or systemctl is unavailable".into(),
        ));
    }
    let rendered = render_zram_generator_conf(size_expr, algo)?;
    validate_ini_or_conf_text(&rendered)?;
    backup_etc_file_if_readable(
        Path::new(ZRAM_GENERATOR_DROPIN_PATH),
        crate::system_ops::SPEC_ID_ZRAM,
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_zram_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

/// Convenience Polkit helper for Studio to install `/etc/udev/rules.d/65-niridesk-rgb.rules`
/// directly (scoped to ENE MS-ARGB, Maxsun USB_HID, and Razer mouse-only HID interfaces) without
/// pushing users back to a manual terminal command.
pub fn install_rgb_udev_rule() -> Result<(), SystemOpsError> {
    crate::wireless_battery::install_peripheral_udev_rules_via_polkit()
}

/// Build validated `pkexec` argv for enabling/disabling an allowlisted maintenance systemd unit.
pub fn build_maintenance_unit_polkit_args(
    unit: &str,
    enable: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean = unit.trim();
    if !ALLOWED_MAINTENANCE_UNITS.contains(&clean) {
        return Err(SystemOpsError::Validation(format!(
            "maintenance unit '{}' is not in the allowlist ({})",
            sanitize_error_token(clean, 64),
            ALLOWED_MAINTENANCE_UNITS.join(", ")
        )));
    }
    let verb = if enable { "enable" } else { "disable" };
    Ok(vec![
        "systemctl".to_string(),
        verb.to_string(),
        "--now".to_string(),
        clean.to_string(),
    ])
}

/// Enable or disable an allowlisted system maintenance unit (`systemd-oomd.service`, `fstrim.timer`,
/// or `earlyoom.service`) via Polkit.
pub fn toggle_system_maintenance_unit_via_polkit(
    unit: &str,
    enable: bool,
) -> Result<(), SystemOpsError> {
    if !ensure_command_available("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable".into(),
        ));
    }
    let args = build_maintenance_unit_polkit_args(unit, enable)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}
