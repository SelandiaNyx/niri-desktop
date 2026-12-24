//! Card `"appearance-ecosystem"` — 9-app cross-ecosystem atomic theme synchronization matrix.
//!
//! - **What this file owns**: Rendering the 9 target status chips, initial async probing, live
//!   theme-change summary updates, and manual "Sync All Targets" action.
//! - **Explicitly does NOT own**: Fonts/icons/cursor controls (`fonts_card.rs`, `fonts_actions.rs`).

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
            "切换主题时自动原子更新以下 9 类桌面组件与终端应用配置，保留用户既有功能选项。",
            "Switching themes atomically updates all 9 desktop toolkits and CLI applications while preserving user options.",
        )),
    );

    let sync_now_btn = gtk4::Button::with_label(tr(loc, "立即重新同步", "Sync All Targets"));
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
        "全部 9 项跨应用主题配置均处于实时联动状态。",
        "All 9 ecosystem targets are linked for atomic live synchronization.",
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
                                tr(cur_loc, "已同步", "Synced"),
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
                                    format!("未检测到可执行文件，配置已写入：{path}")
                                }
                                UiLocale::EnUs => {
                                    format!("Application binary not found; config staged at {path}")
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
        let apply_fn = Rc::clone(&apply_eco_statuses);
        let st_lbl = sync_status_lbl;
        sync_now_btn.connect_clicked(move |btn| {
            let cfg = {
                let mut guard = rt.theme_state.borrow_mut();
                guard.recompute();
                guard.clone()
            };
            let cur_loc = cfg.locale;
            if rt.read_only_mode {
                let msg = tr(
                    cur_loc,
                    "预览模式：已跳过写入跨生态主题配置。",
                    "Preview mode: skipped writing cross-ecosystem target files.",
                );
                st_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            btn.set_sensitive(false);
            let busy_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let spinner = gtk4::Spinner::new();
            spinner.start();
            let busy_lbl = gtk4::Label::new(Some(tr(cur_loc, "正在同步…", "Syncing…")));
            busy_box.append(&spinner);
            busy_box.append(&busy_lbl);
            btn.set_child(Some(&busy_box));

            let btn_done = btn.clone();
            let apply_done = Rc::clone(&apply_fn);
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            rt.sync_cross_app_themes_with_status(&cfg, move |statuses| {
                btn_done.set_label(tr(cur_loc, "立即重新同步", "Sync All Targets"));
                btn_done.set_sensitive(true);
                let failed_cnt = statuses
                    .iter()
                    .filter(|(_, s)| matches!(s, EcoSyncState::Failed(_)))
                    .count();
                let not_installed_cnt = statuses
                    .iter()
                    .filter(|(_, s)| matches!(s, EcoSyncState::NotInstalled(_)))
                    .count();
                apply_done(statuses, cur_loc);
                let msg = if failed_cnt > 0 {
                    match cur_loc {
                        UiLocale::ZhCn => {
                            format!("跨生态主题同步完成，其中 {failed_cnt} 项写入失败。")
                        }
                        UiLocale::EnUs => {
                            format!("Theme sync finished with {failed_cnt} failed target(s).")
                        }
                    }
                } else if not_installed_cnt > 0 {
                    match cur_loc {
                        UiLocale::ZhCn => {
                            format!("主题配置已写入（{not_installed_cnt} 项可选组件未安装）。")
                        }
                        UiLocale::EnUs => {
                            format!("Theme configs synced ({not_installed_cnt} optional app(s) not installed).")
                        }
                    }
                } else {
                    tr(
                        cur_loc,
                        "已完成全部 9 项跨应用主题原子同步。",
                        "Synchronized all 9 cross-ecosystem theme targets.",
                    )
                    .to_string()
                };
                st_done.set_text(&msg);
                coord_done.toast(&msg);
            });
        });
    }

    eco_card
}
