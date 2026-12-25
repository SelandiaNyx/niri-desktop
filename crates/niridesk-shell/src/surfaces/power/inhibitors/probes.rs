//! Pure `/proc/uptime` and UEFI firmware availability probes for the power overlay.
//!
//! Responsibilities:
//! - Defines canonical kernel paths (`/proc/uptime`, `/sys/firmware/efi`).
//! - Probes UEFI firmware availability via directory inspection so legacy BIOS machines hide
//!   the UEFI reboot entry gracefully (`AGENTS.md` Rule 1).
//! - Parses Linux `/proc/uptime` integer seconds without floating-point rounding and formats
//!   strict single-language `ZhCn` / `EnUs` uptime micro-badge strings.
//!
//! Explicit non-responsibilities / safety boundaries:
//! - Zero GTK/GLib dependencies and zero subprocess spawning.
//! - Never writes to procfs/sysfs or mutates environment state.

use std::path::Path;

use niridesk_ipc::UiLocale;

/// Linux kernel uptime procfs file.
pub(crate) const PROC_UPTIME_PATH: &str = "/proc/uptime";
/// Sysfs directory exposed only when booted under UEFI firmware.
pub(crate) const EFI_FIRMWARE_PATH: &str = "/sys/firmware/efi";

/// Returns `true` when the kernel exposes a UEFI firmware directory at `path`.
/// Uses pure filesystem inspection so legacy BIOS machines gracefully hide the UEFI entry.
pub(crate) fn has_efi_firmware_at(path: &Path) -> bool {
    path.is_dir()
}

/// Parses integer uptime seconds from Linux `/proc/uptime` content (e.g. `"172860.87 3937100.81"`).
/// Avoids floating-point rounding by validating and parsing integer digits directly.
pub(crate) fn parse_proc_uptime_secs(raw: &str) -> Option<u64> {
    let first = raw.split_whitespace().next()?;
    if first.is_empty() {
        return None;
    }
    let (int_part, frac_part) = match first.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (first, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    int_part.parse::<u64>().ok()
}

/// Formats uptime seconds into strict single-language copy with compact tabular layout.
pub(crate) fn format_uptime_localized(secs: u64, locale: UiLocale) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    match locale {
        UiLocale::ZhCn => {
            if days > 0 {
                format!("已运行 {days}天 {hours:02}时 {mins:02}分")
            } else if hours > 0 {
                format!("已运行 {hours}时 {mins:02}分")
            } else if mins > 0 {
                format!("已运行 {mins}分")
            } else {
                "已运行 不足 1 分".to_string()
            }
        }
        UiLocale::EnUs => {
            if days > 0 {
                format!("Up {days}d {hours:02}h {mins:02}m")
            } else if hours > 0 {
                format!("Up {hours}h {mins:02}m")
            } else if mins > 0 {
                format!("Up {mins}m")
            } else {
                "Up <1m".to_string()
            }
        }
    }
}
