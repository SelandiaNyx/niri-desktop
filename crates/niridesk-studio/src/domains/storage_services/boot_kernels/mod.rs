//! Domain 7 Submodule — Bootloader Detection, Installed Kernel Inventory, Default Kernel
//! Switcher & Btrfs Snapper Snapshots (`"boot-snap"` sub-tab).
//!
//! ## Submodules
//! - [`kernels_card`]: `"boot-kernels"` bootloader/kernel inventory and Polkit default switcher.
//! - [`snapper_card`]: `"storage-snapper"` Btrfs Snapper timeline and 1-click Polkit creator.
//! - [`tests`]: single-language copy and snapshot description sanitization tests.
//!
//! ## Fault-Isolation & Safety Boundaries
//! - Unsupported bootloaders (`BootloaderKind::Unknown`) and missing Snapper configs degrade
//!   cleanly without erroring; kernel switching and snapshot creation enforce Polkit and respect
//!   `runtime.read_only_mode`; all raw kernel/bootloader/snapshot labels carry `"nd-user-content"`.

mod kernels_card;
mod snapper_card;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BootKernelStatus, BootloaderKind};

use crate::domains::sanitize::is_bidi_or_invisible_format;

pub(super) use kernels_card::build_boot_kernels_card;
pub(super) use snapper_card::build_snapper_card;

pub(super) type BootStatusCallback = Rc<dyn Fn(&BootKernelStatus)>;

pub(super) fn default_snapshot_description(locale: UiLocale) -> &'static str {
    tr(locale, "工作室系统快照", "NiriDesk Studio Snapshot")
}

/// Trim whitespace and strip ASCII/C1 controls plus canonical 17-char Bidi/BOM/ZWSP marks from
/// user-entered Snapper snapshot descriptions, falling back to the localized default when empty.
pub(super) fn sanitize_snapshot_description(raw: &str, locale: UiLocale) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_or_invisible_format(*c))
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        default_snapshot_description(locale).to_string()
    } else {
        cleaned
    }
}

/// Sanitize untrusted single-line error text (whitespace-first collapse, controls & 17-char Bidi).
pub(super) fn sanitize_error_text(raw: &str) -> String {
    crate::domains::sanitize::sanitize_error_text(raw, 160)
}

pub(super) fn bootloader_label(kind: BootloaderKind, locale: UiLocale) -> &'static str {
    match kind {
        BootloaderKind::Grub => "GRUB",
        BootloaderKind::SystemdBoot => "systemd-boot",
        BootloaderKind::Unknown => tr(locale, "未检测到或暂不支持", "Unsupported / Not Detected"),
    }
}

pub(super) fn resolve_default_kernel_display(status: &BootKernelStatus, locale: UiLocale) -> &str {
    if let Some(def_entry) = status.installed_kernels.iter().find(|k| k.is_default) {
        return def_entry.display_name.as_str();
    }
    if let Some(ref raw) = status.grub_default_entry
        && !raw.trim().is_empty()
    {
        return raw.trim();
    }
    tr(locale, "未指定", "Unspecified")
}

pub(super) fn localize_snapper_type(snap_type: &str, locale: UiLocale) -> &'static str {
    match snap_type.trim() {
        "pre" => tr(locale, "变更前", "Pre"),
        "post" => tr(locale, "变更后", "Post"),
        "single" => tr(locale, "独立快照", "Single"),
        _ => tr(locale, "快照", "Snapshot"),
    }
}
