//! Mounts stay passive until a user selects a filesystem and accepts
//! its wake-up warning. Capacity samples never carry over to another
//! mount generation or into the sensor and removable-device sections.

use super::{Context, grouping::*, review};
use crate::domains::{
    build_disclosure, build_list, build_list_row, clear_box_children, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DiskTelemetry, StorageOverview};

struct Meter {
    label: glib::WeakRef<gtk4::Label>,
    bar: glib::WeakRef<gtk4::ProgressBar>,
}

impl Meter {
    fn update(&self, disk: Option<&DiskTelemetry>) {
        let (Some(label), Some(bar)) = (self.label.upgrade(), self.bar.upgrade()) else {
            return;
        };
        label.set_visible(disk.is_some());
        bar.set_visible(disk.is_some());
        let Some(disk) = disk else {
            return;
        };
        let pct = sanitize_usage_percent(disk.usage_percent);
        bar.remove_css_class("err");
        bar.remove_css_class("warn");
        if pct >= 96.0 {
            bar.add_css_class("err");
        } else if pct >= 90.0 {
            bar.add_css_class("warn");
        }
        bar.set_fraction(f64::from(pct / 100.0).clamp(0., 1.));
        label.set_text(&format!(
            "{} / {} ({pct:.0}%)",
            format_bytes_compact(disk.used_bytes),
            format_bytes_compact(disk.total_bytes)
        ));
    }
}

fn confirm(loc: UiLocale, target: &str) -> libadwaita::AlertDialog {
    let dialog = review::dialog(
        loc,
        tr(
            loc,
            "读取这个文件系统的用量？",
            "Check usage for this filesystem?",
        ),
        tr(
            loc,
            "读取空间用量可能会唤醒磁盘。只读取一次，不会改动文件。",
            "Reading usage may wake the drive. This one-time check leaves your files unchanged.",
        ),
        target,
    );
    dialog.add_response("check", tr(loc, "读取用量", "Check usage"));
    dialog
}

fn row(
    list: &gtk4::Box,
    disk: &DiskTelemetry,
    count: usize,
    loc: UiLocale,
    enabled: bool,
) -> (gtk4::Button, Meter) {
    let path = sanitize_display_text(
        &disk.mount_point.display().to_string(),
        MAX_DISPLAY_PATH_CHARS,
    );
    let title = if path.is_empty() {
        tr(loc, "未命名挂载点", "Unnamed mount")
    } else {
        &path
    };
    let row = build_list_row(
        Some("drive-harddisk-symbolic"),
        title,
        format_mount_subtitle(disk, count, loc).as_deref(),
        false,
    );
    row.title.add_css_class("nd-user-content");
    if let Some(sub) = &row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let meter = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    meter.set_valign(gtk4::Align::Center);
    let label = gtk4::Label::new(None);
    label.set_xalign(1.);
    label.add_css_class("nd-metric-sm");
    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("nd-meter");
    bar.set_size_request(100, -1);
    bar.update_property(&[gtk4::accessible::Property::Label(title)]);
    meter.append(&label);
    meter.append(&bar);
    let binding = Meter {
        label: label.downgrade(),
        bar: bar.downgrade(),
    };
    binding.update(None);
    row.trailing.append(&meter);
    let button = gtk4::Button::with_label(tr(loc, "读取用量", "Check usage"));
    button.add_css_class("nd-pill-btn");
    set_pointer(&button);
    button.set_sensitive(enabled);
    if !enabled {
        button.set_tooltip_text(Some(tr(
            loc,
            "预览模式或无法安全访问这个挂载点。",
            "Preview mode or mount unavailable for a safe usage check.",
        )));
    }
    row.trailing.append(&button);
    list.append(&row.root);
    (button, binding)
}

pub(super) fn populate_mounts_section(
    mounts_box: &gtk4::Box,
    view: &StorageOverview,
    ctx: &Context,
) {
    let locale = ctx.loc;
    clear_box_children(mounts_box);
    if !view.mounts_available || view.mounts.is_empty() {
        let note = if view.mounts_available {
            tr(
                locale,
                "未发现可单独识别的本地挂载点。",
                "No uniquely identified local mounts.",
            )
        } else {
            tr(
                locale,
                "挂载信息不可用或不完整，请刷新列表。",
                "Mount information is unavailable or incomplete. Refresh the list.",
            )
        };
        let label = gtk4::Label::new(Some(note));
        label.add_css_class("nd-caption");
        label.set_xalign(0.);
        label.set_wrap(true);
        mounts_box.append(&label);
        if view.mounts.is_empty() {
            return;
        }
    }

    let grouped = group_mounts_by_device(&view.mounts);
    let fs_list = build_list();
    let mut extra_subvols = Vec::new();
    for g in grouped {
        let disk = g.primary;
        let point = disk.mount_point.display().to_string();
        let query = view.capacity(disk);
        let enabled = query.is_some() && !ctx.rt.read_only_mode;
        let (button, meter) = row(&fs_list, disk, g.sub_mounts.len(), locale, enabled);
        if g.sub_mounts.len() > 1 {
            extra_subvols.push((point.clone(), g.sub_mounts));
        }
        if enabled && let Some(query) = query {
            let target = format!("{}\n{}", disk.device, point);
            let ctx = ctx.clone();
            let meter = std::rc::Rc::new(meter);
            button.connect_clicked(move|btn|{
                let Some(req)=review::Request::begin(&ctx,btn) else{return;};
                let query=query.clone();
                let meter=std::rc::Rc::clone(&meter);
                req.choose(confirm(locale,&target),move|req,answer|{
                    if answer!="check"{return;}
                    let work=req.ctx.clone();
                    work.show(tr(locale,"正在读取用量…","Checking usage…"));
                    meter.update(None);
                    work.coord.spawn_scoped(&work.rt,query.read(),move|result|{
                        if !req.ctx.current(){return;}
                        match result {
                            Ok(data)=>{
                                meter.update(Some(&data));
                                req.finish(tr(locale,"用量已更新，刷新列表会清除本次读数。","Usage updated. Refreshing the list clears this reading."),false);
                            }
                            Err(issue)=>req.failed(issue),
                        }
                    });
                });
            });
        }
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
                chip.set_max_width_chars(22);
                chip.set_ellipsize(pango::EllipsizeMode::End);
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
            tr(
                locale,
                "展开全部子卷与共享挂载点",
                "All Subvolume & Shared Mount Points",
            ),
            Some(&badge_txt),
            false,
            &chips_flow,
        );
        mounts_box.append(&exp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_is_hidden_until_checked_and_defaults_to_cancel() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let disk = DiskTelemetry {
                    mount_point: format!("/media/{}", "x".repeat(300)).into(),
                    device: "/dev/test".into(),
                    fs_type: "btrfs".into(),
                    usage_percent: 97.,
                    total_bytes: u64::MAX,
                    used_bytes: u64::MAX,
                    available_bytes: 0,
                };
                let (card, _, body) = super::super::frame(loc);
                let list = build_list();
                body.append(&list);
                let (button, meter) = row(&list, &disk, 4, loc, false);
                assert!(!button.is_sensitive());
                let label = meter.label.upgrade().unwrap();
                let bar = meter.bar.upgrade().unwrap();
                assert!(!label.is_visible() && !bar.is_visible());
                meter.update(Some(&disk));
                assert!(label.text().contains("97%") && bar.has_css_class("err"));
                let dialog = confirm(loc, "/dev/test\n/media/My Data");
                assert!(dialog.body().contains(tr(loc, "唤醒", "wake")));
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response().as_str(), "cancel");
                let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("MOUNT_GTK_COMPLETED {loc:?} min={width}");
                assert!(width <= 728);
                meter.update(None);
                assert!(!label.is_visible() && !bar.is_visible());
            }
        });
    }
}
