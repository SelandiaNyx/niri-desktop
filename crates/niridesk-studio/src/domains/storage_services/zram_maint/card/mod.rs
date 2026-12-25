//! Thin facade for the `storage-zram-maint` section card (`zram_maint::card`).
//!
//! - **Owns**: Composing the card header, readout grid, missing-generator banner, configurator
//!   pane, maintenance guard rows, weak-referenced status applier/refresher, and Polkit wiring.
//! - **Submodules**: `readout` (stat tiles + notice banner), `controls` (preset pills + guard
//!   rows), `format` (Bidi sanitizer + localized formatters), `status` (`WeakRef` applier + async
//!   refresh), and `tests` (unit tests).
//! - **Boundaries**: Does not own Polkit writes (`super::zram_actions`) or `/proc/swaps` helpers
//!   (`super::helpers`). Captured callback widgets use `glib::WeakRef` to prevent cycles.

mod controls;
mod format;
mod readout;
mod status;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PowerHardwareStatus;

use crate::domains::{DomainCoordinator, build_section_card, set_pointer};
use crate::runtime::StudioRuntime;

use super::zram_actions::{wire_apply_zram_button, wire_maintenance_switches};
use self::controls::{build_configurator_pane, build_maintenance_section, wire_preset_pills};
use self::readout::{build_missing_banner, build_readout_grid};
use self::status::{ZramCardWeakWidgets, make_apply_status, make_refresh_status};

pub(super) type ZramStatusApplier = Rc<dyn Fn(&PowerHardwareStatus, bool, &[String])>;

/// Build the `"storage-zram-maint"` section card for ZRAM compression and maintenance guards.
pub(in super::super) fn build_zram_maint_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "ZRAM 内存压缩与后台维护保护",
            "ZRAM Memory Compression & Maintenance Guards",
        ),
        Some(tr(
            loc,
            "配置基于内存压缩的高效交换空间，并管理防止内存耗尽卡死与维持固态硬盘性能的后台守护服务。",
            "Configure compressed ZRAM swap capacity and algorithm, and toggle OOM freeze protection and weekly SSD TRIM.",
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
    let maint = build_maintenance_section(runtime, loc);
    body.append(&readout.grid);
    body.append(&missing_banner);
    body.append(&cfg.pane);
    body.append(&maint.header);
    body.append(&maint.list);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改 ZRAM 配置或切换后台维护服务将弹出 Polkit 管理员鉴权窗口。",
        "Applying ZRAM config or toggling maintenance guards requests Polkit authentication.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    wire_preset_pills(&cfg.size_buttons, &cfg.selected_size);
    wire_preset_pills(&cfg.algo_buttons, &cfg.selected_algo);

    let updating_switches = Rc::new(Cell::new(false));
    let weak_widgets = ZramCardWeakWidgets::from_widgets(
        &zram_badge,
        &readout.dev_val_lbl,
        &readout.expr_val_lbl,
        &readout.algo_val_lbl,
        &missing_banner,
        &cfg.size_buttons,
        &cfg.algo_buttons,
        &maint.oomd_badge,
        &maint.oomd_switch,
        &maint.fstrim_badge,
        &maint.fstrim_switch,
    );

    let apply_status = make_apply_status(
        weak_widgets,
        Rc::clone(&cfg.selected_size),
        Rc::clone(&cfg.selected_algo),
        Rc::clone(&updating_switches),
        runtime.read_only_mode,
        loc,
    );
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
    let ref_fn = Rc::clone(&refresh_status);
    refresh_btn.connect_clicked(move |_| ref_fn());

    wire_apply_zram_button(
        &cfg.apply_zram_btn,
        runtime,
        coord,
        &cfg.selected_size,
        &cfg.selected_algo,
        &status_lbl,
        &apply_status,
        loc,
    );
    wire_maintenance_switches(
        maint.oomd_switch,
        maint.fstrim_switch,
        runtime,
        coord,
        &updating_switches,
        &status_lbl,
        &apply_status,
        loc,
    );

    card
}
