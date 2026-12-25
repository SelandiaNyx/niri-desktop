//! Pure backing-device mount grouping and text formatting helpers for `"storage-mounts"`.
//!
//! Deduplicates Btrfs subvolumes and bind mounts across any Arch Linux storage layout by
//! grouping `/proc/mounts` entries by backing block device (Rule 1), falling back to the
//! mountpoint path when the source device string is empty. Contains no GTK dependencies so
//! all grouping and formatting invariants stay directly unit-testable.

use niridesk_ipc::UiLocale;
use niridesk_sys::DiskTelemetry;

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

/// Group `/proc/mounts` entries by backing block device, preferring `/` then the shortest
/// mountpoint path as the primary row. `sub_mounts` is sorted and deduplicated.
pub(super) fn group_mounts_by_device(mounts: &[DiskTelemetry]) -> Vec<GroupedFilesystem<'_>> {
    let mut groups: Vec<(String, Vec<&DiskTelemetry>)> = Vec::new();
    for m in mounts {
        let trimmed_dev = m.device.trim();
        let key = if !trimmed_dev.is_empty() {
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
    let unit_suffix = prev_badge.split(" · ").nth(1);
    let fs_cnt = count_unique_filesystems(mounts);
    let mount_head = match locale {
        UiLocale::ZhCn => format!("{fs_cnt} 个文件系统"),
        UiLocale::EnUs => format!("{fs_cnt} Disks"),
    };
    match unit_suffix {
        Some(sfx) => format!("{mount_head} · {sfx}"),
        None => mount_head,
    }
}

/// Build the optional subtitle (`fs_type · short_dev · N subvolume mounts`) for a primary row.
pub(super) fn format_mount_subtitle(
    disk: &DiskTelemetry,
    sub_mount_count: usize,
    locale: UiLocale,
) -> Option<String> {
    let trimmed_dev = disk.device.trim();
    let short_dev = trimmed_dev.strip_prefix("/dev/").unwrap_or(trimmed_dev);
    let mut meta_parts: Vec<String> = Vec::new();
    let fs_type = disk.fs_type.trim();
    if !fs_type.is_empty() {
        meta_parts.push(fs_type.to_string());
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

/// Format a removable drive display title using its label when present, or the device path.
pub(super) fn format_removable_display_name(label: &str, block_device: &str) -> String {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        block_device.to_string()
    } else {
        format!("{trimmed} ({block_device})")
    }
}
