//! Read-only application theme inventory for the appearance-ecosystem card.
//! Rechecking the targets must never publish files, including in a preview.
//! Font and pointer controls have their own confirmation paths.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_section_card, build_tile_grid,
    configure_ellipsize, set_badge_state, set_pointer,
};
use crate::runtime::{EcoSyncState, StudioRuntime};

use super::super::AppearanceSyncHooks;

/// Build Card `"appearance-ecosystem"` for the 9-app cross-ecosystem theme sync matrix.
pub(in crate::domains::appearance) fn build_ecosystem_sync_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (eco_card, eco_actions, eco_body) = build_section_card(
        tr(loc, "跨生态应用主题同步", "Cross-Ecosystem Theme Sync"),
        Some(tr(
            loc,
            "切换桌面外观时不会改写应用配置。检查各项当前状态。",
            "Changing desktop appearance leaves application settings untouched. Check their current status here.",
        )),
    );

    let sync_now_btn = gtk4::Button::with_label(tr(loc, "重新检查", "Check Again"));
    sync_now_btn.add_css_class("nd-action-primary");
    set_pointer(&sync_now_btn);
    eco_actions.append(&sync_now_btn);

    let eco_targets = [
        "Niri",
        "GTK3/GTK4",
        "Qt6/KDE",
        "Alacritty",
        "Fcitx5",
        "btop",
        "cava",
        "mpv",
        "Fish",
    ];
    let eco_flow = build_tile_grid(5);
    eco_flow.set_min_children_per_line(3);

    let eco_chip_labels: Rc<RefCell<Vec<(&'static str, gtk4::Label)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for target_name in eco_targets {
        let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        chip.add_css_class("nd-tile");
        let name_lbl = gtk4::Label::new(Some(target_name));
        name_lbl.add_css_class("nd-row-title");
        name_lbl.set_halign(gtk4::Align::Start);
        name_lbl.set_hexpand(true);
        name_lbl.set_width_chars(1);
        configure_ellipsize(&name_lbl, 12);
        let status_lbl = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
        status_lbl.add_css_class("nd-badge");
        chip.append(&name_lbl);
        chip.append(&status_lbl);
        append_tile_to_grid(&eco_flow, &chip, 140);
        eco_chip_labels
            .borrow_mut()
            .push((target_name, status_lbl));
    }

    let sync_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "此检查只读取配置状态。",
        "This check only reads configuration status.",
    )));
    sync_status_lbl.add_css_class("nd-caption");
    sync_status_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sync_status_lbl, 96);

    eco_body.append(&eco_flow);
    eco_body.append(&sync_status_lbl);

    type EcoStatusApplier = Rc<dyn Fn(Vec<(&'static str, EcoSyncState)>, UiLocale)>;
    let apply_eco_statuses: EcoStatusApplier = {
        let chips_ref = Rc::clone(&eco_chip_labels);
        Rc::new(move |statuses: Vec<(&'static str, EcoSyncState)>, cur_loc: UiLocale| {
            let chips = chips_ref.borrow();
            for (target_name, st) in statuses {
                if let Some((_, lbl)) = chips.iter().find(|(n, _)| *n == target_name) {
                    match st {
                        EcoSyncState::Synced(path) => {
                            set_badge_state(
                                lbl,
                                BadgeKind::Ok,
                                tr(cur_loc, "已检测", "Found"),
                            );
                            lbl.set_tooltip_text(Some(&path));
                        }
                        EcoSyncState::NotInstalled(path) => {
                            set_badge_state(
                                lbl,
                                BadgeKind::Warn,
                                tr(cur_loc, "未安装", "Not installed"),
                            );
                            let tip = match cur_loc {
                                UiLocale::ZhCn => {
                                    format!("未检测到可执行文件，检查位置 {path}")
                                }
                                UiLocale::EnUs => {
                                    format!("Application binary not detected. Checked {path}")
                                }
                            };
                            lbl.set_tooltip_text(Some(&tip));
                        }
                        EcoSyncState::Failed(err) => {
                            set_badge_state(
                                lbl,
                                BadgeKind::Err,
                                tr(cur_loc, "失败", "Failed"),
                            );
                            lbl.set_tooltip_text(Some(&err));
                        }
                    }
                }
            }
        })
    };

    {
        let apply_fn = Rc::clone(&apply_eco_statuses);
        coord.spawn_scoped(
            runtime,
            StudioRuntime::probe_eco_targets_async(),
            move |statuses| {
                apply_fn(statuses, loc);
            },
        );
    }

    {
        let st_lbl = sync_status_lbl.clone();
        hooks.register_theme_updater(move |cfg| {
            let cur_loc = cfg.locale;
            st_lbl.set_text(&match cur_loc {
                UiLocale::ZhCn => format!(
                    "当前生效：{}（{}，{}）· 侧栏位置：{}",
                    cfg.resolved.label(cur_loc),
                    cfg.mode.label(cur_loc),
                    cfg.eye_care.label(cur_loc),
                    cfg.rail_edge.label(cur_loc),
                ),
                UiLocale::EnUs => format!(
                    "Active: {} ({}, {}) · Dock: {}",
                    cfg.resolved.label(cur_loc),
                    cfg.mode.label(cur_loc),
                    cfg.eye_care.label(cur_loc),
                    cfg.rail_edge.label(cur_loc),
                ),
            });
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        sync_now_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let weak=btn.downgrade();
            let done=Rc::clone(&apply_eco_statuses);
            coord_c.spawn_scoped(&rt,StudioRuntime::probe_eco_targets_async(),move |statuses| {
                if let Some(btn)=weak.upgrade() {
                    btn.set_sensitive(true);
                    done(statuses,loc);
                }
            });
        });
    }
    eco_card
}
