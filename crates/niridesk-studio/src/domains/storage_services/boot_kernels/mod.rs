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

use crate::domains::sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

pub(super) use kernels_card::build_boot_kernels_card;
pub(super) use snapper_card::build_snapper_card;

pub(super) type BootStatusCallback = Rc<dyn Fn(&BootKernelStatus)>;

pub(super) fn default_snapshot_description(locale: UiLocale) -> &'static str {
    tr(locale, "工作室系统快照", "NiriDesk Studio Snapshot")
}

/// Backend scalar limit enforced by `niridesk_sys::build_snapper_create_polkit_args`.
pub(super) const MAX_SNAPSHOT_DESC_CHARS: usize = 200;
/// Backend UTF-8 byte limit enforced by `niridesk_sys::build_snapper_create_polkit_args`.
pub(super) const MAX_SNAPSHOT_DESC_BYTES: usize = 800;

/// Collapse Unicode whitespace (including CR/LF/TAB/VT/FF/NEL) to `' '`, strip ASCII/C1 controls
/// plus canonical 17-char Bidi/BOM/ZWSP marks, and cap to the backend Polkit limits
/// (`<= 200` chars / `<= 800` UTF-8 bytes), falling back to the localized default when empty.
pub(super) fn sanitize_snapshot_description(raw: &str, locale: UiLocale) -> String {
    const { assert!(MAX_SNAPSHOT_DESC_CHARS * 4 <= MAX_SNAPSHOT_DESC_BYTES) };
    let cleaned = sanitize_single_line(raw, MAX_SNAPSHOT_DESC_CHARS);
    if cleaned.is_empty() {
        default_snapshot_description(locale).to_string()
    } else {
        cleaned
    }
}

/// Sanitize an untrusted Snapper metadata field for single-line display, falling back to `"-"`.
pub(super) fn sanitize_snapper_display_field(raw: &str, max_chars: usize) -> String {
    let cleaned = sanitize_single_line(raw, max_chars);
    if cleaned.is_empty() {
        "-".to_string()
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

fn is_invisible_or_noise(ch: char) -> bool {
    ch.is_whitespace() || ch.is_control() || is_bidi_or_invisible_format(ch)
}

/// Resolve the default kernel label, trimming outer whitespace/control/Bidi noise and falling
/// back to `grub_default_entry` or localized `"Unspecified"` when empty/invisible-only.
///
/// NOTE: returns `&str` to preserve compatibility with `kernels_card.rs` (`set_text(def_txt)`);
/// switching callers to owned `String` would allow interior whitespace/Bidi collapsing as well.
pub(super) fn resolve_default_kernel_display(status: &BootKernelStatus, locale: UiLocale) -> &str {
    if let Some(def_entry) = status.installed_kernels.iter().find(|k| k.is_default) {
        let trimmed = def_entry.display_name.trim_matches(is_invisible_or_noise);
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    if let Some(raw) = status.grub_default_entry.as_deref() {
        let trimmed = raw.trim_matches(is_invisible_or_noise);
        if !trimmed.is_empty() {
            return trimmed;
        }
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
