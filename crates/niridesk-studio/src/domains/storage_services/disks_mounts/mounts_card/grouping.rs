//! Pure backing-device mount grouping and text formatting helpers for `"storage-mounts"`.
//!
//! Deduplicates Btrfs subvolumes and bind mounts across any Arch Linux storage layout by
//! grouping `/proc/self/mountinfo` entries by backing block device (Rule 1), falling back to the
//! mountpoint path when the source device string is empty. Contains no GTK dependencies so
//! all grouping and formatting invariants stay directly unit-testable.

use niridesk_ipc::UiLocale;
use niridesk_sys::DiskTelemetry;

/// Upper bound on displayed device names, fs types, badge segments, and sensor metadata.
pub(super) const MAX_DISPLAY_FIELD_CHARS: usize = 128;
/// Upper bound on displayed mountpoint and block-device paths.
pub(super) const MAX_DISPLAY_PATH_CHARS: usize = 256;
/// Upper bound on displayed cache-cleaner error messages.
pub(in crate::domains::storage_services) const MAX_ERROR_DISPLAY_CHARS: usize = 160;

use crate::domains::sanitize::is_bidi_or_invisible_format;
pub(in crate::domains::storage_services) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Clamp a raw usage percentage into `[0.0, 100.0]`, mapping `NaN`/`±inf` and `-0.0` to `0.0`.
pub(super) fn sanitize_usage_percent(raw: f32) -> f32 {
    if !raw.is_finite() {
        return 0.0;
    }
    let clamped = raw.clamp(0.0, 100.0);
    if clamped == 0.0 { 0.0 } else { clamped }
}

/// A group of mount entries sharing the same backing block device (or mountpoint fallback).
pub(super) struct GroupedFilesystem<'a> {
    pub(super) primary: &'a DiskTelemetry,
    pub(super) sub_mounts: Vec<String>,
}

/// Count unique backing filesystems after deduplicating Btrfs subvolumes and bind mounts.
pub(in crate::domains::storage_services) fn count_unique_filesystems(
    mounts: &[DiskTelemetry],
) -> usize {
    group_mounts_by_device(mounts).len()
}

/// Group `/proc/self/mountinfo` entries by backing block device, preferring `/` then the shortest
/// mountpoint path as the primary row. `sub_mounts` is sorted and deduplicated.
pub(super) fn group_mounts_by_device(mounts: &[DiskTelemetry]) -> Vec<GroupedFilesystem<'_>> {
    let mut groups: Vec<(String, Vec<&DiskTelemetry>)> = Vec::new();
    for m in mounts {
        let trimmed_dev = m.device.trim();
        let has_visible_dev = trimmed_dev
            .chars()
            .any(|c| !c.is_whitespace() && !c.is_control() && !is_bidi_or_invisible_format(c));
        let key = if has_visible_dev {
            trimmed_dev.to_string()
        } else {
            m.mount_point.display().to_string()
        };
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
            list.push(m);
        } else {
            groups.push((key, vec![m]));
        }
    }
    groups
        .into_iter()
        .filter_map(|(_, entries)| {
            // Root `/` always wins as the primary representative regardless of sibling lengths.
            let primary = entries.iter().copied().min_by_key(|d| {
                let mp = d.mount_point.display().to_string();
                let is_root = usize::from(mp != "/");
                (is_root, mp.len(), mp)
            })?;
            let mut sub_mounts: Vec<String> = entries
                .iter()
                .map(|d| d.mount_point.display().to_string())
                .collect();
            sub_mounts.sort();
            sub_mounts.dedup();
            Some(GroupedFilesystem {
                primary,
                sub_mounts,
            })
        })
        .collect()
}

/// Rebuild the leading filesystem count of Domain 7's hero badge while preserving any
/// trailing `" · M Units"` half.
pub(super) fn format_hero_badge(
    prev_badge: &str,
    mounts: &[DiskTelemetry],
    locale: UiLocale,
) -> String {
    let unit_suffix = prev_badge.split_once(" · ").map(|(_, rest)| rest);
    let fs_cnt = count_unique_filesystems(mounts);
    let mount_head = match locale {
        UiLocale::ZhCn => format!("{fs_cnt} 个文件系统"),
        UiLocale::EnUs if fs_cnt == 1 => "1 filesystem".to_owned(),
        UiLocale::EnUs => format!("{fs_cnt} filesystems"),
    };
    match unit_suffix {
        Some(sfx) => {
            let clean_sfx = sanitize_display_text(sfx, MAX_DISPLAY_FIELD_CHARS);
            if clean_sfx.is_empty() {
                mount_head
            } else {
                format!("{mount_head} · {clean_sfx}")
            }
        }
        None => mount_head,
    }
}

/// Build the optional subtitle (`fs_type · short_dev · N subvolume mounts`) for a primary row.
pub(super) fn format_mount_subtitle(
    disk: &DiskTelemetry,
    sub_mount_count: usize,
    locale: UiLocale,
) -> Option<String> {
    let clean_dev = sanitize_display_text(&disk.device, MAX_DISPLAY_FIELD_CHARS);
    let short_dev = clean_dev.strip_prefix("/dev/").unwrap_or(&clean_dev);
    let mut meta_parts: Vec<String> = Vec::new();
    let fs_type = sanitize_display_text(&disk.fs_type, MAX_DISPLAY_FIELD_CHARS);
    if !fs_type.is_empty() {
        meta_parts.push(fs_type);
    }
    if !short_dev.is_empty() {
        meta_parts.push(short_dev.to_string());
    }
    if sub_mount_count > 1 {
        meta_parts.push(match locale {
            UiLocale::ZhCn => format!("{sub_mount_count} 个子卷挂载点"),
            UiLocale::EnUs => format!("{sub_mount_count} subvolume mounts"),
        });
    }
    (!meta_parts.is_empty()).then(|| meta_parts.join(" · "))
}

/// Format a removable drive display title using its sanitized label when present, or the
/// sanitized device path. Actions always use a separate kernel identity receipt.
pub(super) fn format_removable_display_name(label: &str, block_device: &str) -> String {
    let clean_label = sanitize_display_text(label, MAX_DISPLAY_FIELD_CHARS);
    let clean_dev = sanitize_display_text(block_device, MAX_DISPLAY_PATH_CHARS);
    match (clean_label.is_empty(), clean_dev.is_empty()) {
        (true, _) => clean_dev,
        _ if clean_label == clean_dev => clean_dev,
        (false, true) => clean_label,
        (false, false) => format!("{clean_label} ({clean_dev})"),
    }
}
