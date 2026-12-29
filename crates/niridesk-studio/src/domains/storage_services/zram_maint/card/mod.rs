//! Existing storage-zram-maint card. Live swap readouts, the boot
//! fragment editor and each background job use independent observations
//! and receipts. Refresh never changes a service or restarts a device.

mod controls;
mod editor;
mod format;
mod maintenance;
mod readout;
mod status;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use super::helpers::RuntimeStatus;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{DomainCoordinator, build_section_card, set_pointer};
use crate::runtime::StudioRuntime;

use self::controls::build_configurator_pane;
use self::readout::{build_missing_banner, build_readout_grid};
use self::status::{ZramCardWeakWidgets, make_apply_status, make_refresh_status};

pub(super) type ZramStatusApplier = Rc<dyn Fn(&RuntimeStatus)>;

/// Build the `"storage-zram-maint"` section card for ZRAM compression and maintenance guards.
pub(in super::super) fn build_zram_maint_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "ZRAM 内存压缩与后台维护",
            "ZRAM and background maintenance",
        ),
        Some(tr(
            loc,
            "配置压缩交换空间，查看内存压力保护和磁盘整理计划。",
            "Set up compressed swap, memory pressure protection and scheduled disk trimming.",
        )),
    );

    let zram_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    zram_badge.add_css_class("nd-badge");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新状态", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&zram_badge);
    actions.append(&refresh_btn);

    let readout = build_readout_grid(loc);
    let missing_banner = build_missing_banner(coord, loc);
    let cfg = build_configurator_pane(runtime, loc);
    body.append(&readout.grid);
    body.append(&missing_banner);
    body.append(&cfg.pane);
    maintenance::append(&body, &refresh_btn, runtime, coord, loc);

    let status_lbl = gtk4::Label::new(None);
    status_lbl.set_visible(false);
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let editor = editor::Editor::bind(&cfg, runtime, coord, loc);

    let weak_widgets = ZramCardWeakWidgets::from_widgets(
        &zram_badge,
        &readout.dev_val_lbl,
        &readout.expr_val_lbl,
        &readout.algo_val_lbl,
        &missing_banner,
    );
    let apply_status = make_apply_status(weak_widgets, loc);
    let refresh_status = make_refresh_status(
        runtime,
        coord,
        &apply_status,
        &refresh_btn,
        &status_lbl,
        &zram_badge,
        loc,
    );
    refresh_status();
    editor.refresh();
    refresh_btn.connect_clicked(move |_| {
        refresh_status();
        editor.refresh();
    });

    card
}
