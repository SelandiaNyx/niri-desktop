//! NVMe hwmon thermal pill bar and grouped filesystem capacity meter view for `"storage-mounts"`.
//!
//! Owns rendering of `thermals_box` (capped at `MAX_NVME_PILLS` badges with an overflow count)
//! and `mounts_box` (deduplicated partition rows, progress bars with warn/err thresholds, and
//! an expandable `FlowBox` disclosure for Btrfs subvolumes and shared mountpoints).
//! Does NOT own UDisks2 removable drive controls (`removable_view`) or card lifecycle (`mod.rs`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DiskTelemetry, ThermalSensor};

use super::grouping::{
    MAX_DISPLAY_PATH_CHARS, format_mount_subtitle, format_nvme_temp_pill, format_sensor_tooltip,
    group_mounts_by_device, sanitize_display_text, sanitize_usage_percent,
};
use crate::domains::{build_disclosure, build_list, build_list_row, clear_box_children};
use crate::i18n_helpers::format_bytes_compact;

const MAX_NVME_PILLS: usize = 4;

/// Render NVMe hwmon temperature pills into the card header action bar.
pub(super) fn populate_thermals_bar(thermals_box: &gtk4::Box, sensors: &[ThermalSensor]) {
    clear_box_children(thermals_box);

    for sensor in sensors.iter().take(MAX_NVME_PILLS) {
        let pill = gtk4::Label::new(Some(&format_nvme_temp_pill(sensor.temp_c)));
        pill.add_css_class("nd-badge");
        pill.add_css_class("nd-tabular");
        pill.add_css_class("nd-user-content");
        if let Some(tip) = format_sensor_tooltip(&sensor.subsystem, &sensor.label) {
            pill.set_tooltip_text(Some(&tip));
        }
        thermals_box.append(&pill);
    }
    if sensors.len() > MAX_NVME_PILLS {
        let extra = sensors.len() - MAX_NVME_PILLS;
        let more = gtk4::Label::new(Some(&format!("+{extra}")));
        more.add_css_class("nd-badge");
        more.add_css_class("nd-tabular");
        thermals_box.append(&more);
    }
}

/// Render deduplicated local filesystem mountpoints with capacity meters and optional
/// expandable subvolume/bind-mount chips.
pub(super) fn populate_mounts_section(
    mounts_box: &gtk4::Box,
    mounts: &[DiskTelemetry],
    locale: UiLocale,
) {
    clear_box_children(mounts_box);

    if mounts.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "暂无已挂载的本地文件系统分区（可点击右上角刷新重试）。",
            "No active local filesystem mount points detected (click Refresh to retry).",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_wrap(true);
        mounts_box.append(&empty);
        return;
    }

    let grouped = group_mounts_by_device(mounts);
    let fs_list = build_list();
    let mut extra_subvols: Vec<(String, Vec<String>)> = Vec::new();

    for g in &grouped {
        let d = g.primary;
        let mp_str = d.mount_point.display().to_string();
        if g.sub_mounts.len() > 1 {
            extra_subvols.push((mp_str.clone(), g.sub_mounts.clone()));
        }
        let mp_clean = sanitize_display_text(&mp_str, MAX_DISPLAY_PATH_CHARS);
        let mp_disp = if mp_clean.is_empty() {
            tr(locale, "未命名挂载点", "Unnamed mount")
        } else {
            &mp_clean
        };
        let sub_meta = format_mount_subtitle(d, g.sub_mounts.len(), locale);

        let row = build_list_row(
            Some("drive-harddisk-symbolic"),
            mp_disp,
            sub_meta.as_deref(),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(ref sub_lbl) = row.subtitle {
            sub_lbl.add_css_class("nd-user-content");
        }

        let pb = gtk4::ProgressBar::new();
        pb.add_css_class("nd-meter");
        pb.set_size_request(140, -1);
        pb.set_valign(gtk4::Align::Center);
        pb.update_property(&[gtk4::accessible::Property::Label(mp_disp)]);
        let usage_pct = sanitize_usage_percent(d.usage_percent);
        if usage_pct >= 96.0 {
            pb.add_css_class("err");
        } else if usage_pct >= 90.0 {
            pb.add_css_class("warn");
        }
        pb.set_fraction(f64::from(usage_pct / 100.0).clamp(0.0, 1.0));

        let v_lbl = gtk4::Label::new(Some(&format!(
            "{} / {} ({:.0}%)",
            format_bytes_compact(d.used_bytes),
            format_bytes_compact(d.total_bytes),
            usage_pct
        )));
        v_lbl.add_css_class("nd-metric-sm");
        v_lbl.set_width_chars(22);
        v_lbl.set_xalign(1.0);
        v_lbl.set_valign(gtk4::Align::Center);

        row.trailing.append(&pb);
        row.trailing.append(&v_lbl);
        fs_list.append(&row.root);
    }
    mounts_box.append(&fs_list);

    if !extra_subvols.is_empty() {
        let total_mps: usize = extra_subvols.iter().map(|(_, v)| v.len()).sum();
        let chips_flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(6)
            .column_spacing(6)
            .row_spacing(6)
            .hexpand(true)
            .build();
        for (_, mps) in &extra_subvols {
            for mp in mps {
                let clean_mp = sanitize_display_text(mp, MAX_DISPLAY_PATH_CHARS);
                let chip_txt = if clean_mp.is_empty() {
                    tr(locale, "未命名挂载点", "Unnamed mount")
                } else {
                    &clean_mp
                };
                let chip = gtk4::Label::new(Some(chip_txt));
                chip.add_css_class("nd-badge");
                chip.add_css_class("nd-user-content");
                chip.set_tooltip_text(Some(chip_txt));
                let fbc = gtk4::FlowBoxChild::new();
                fbc.set_focusable(false);
                fbc.set_child(Some(&chip));
                chips_flow.insert(&fbc, -1);
            }
        }
        let badge_txt = match locale {
            UiLocale::ZhCn => format!("{total_mps} 个挂载点"),
            UiLocale::EnUs => format!("{total_mps} mounts"),
        };
        let exp = build_disclosure(
            tr(locale, "展开全部子卷与共享挂载点", "All Subvolume & Shared Mount Points"),
            Some(&badge_txt),
            false,
            &chips_flow,
        );
        mounts_box.append(&exp);
    }
}
