//! Domain 3 Submodule — Niri Scrolling Layout, Window Gaps, Focus Ring & Animations
//! (`display-tiling` inside Sub-Tab 3 `"layout"`).
//!
//! - **What this file owns**:
//!   Structured editor for `niridesk_sys::DesktopSettingsKdl` (`conf/desktop-settings.kdl`):
//!   - Default column proportion presets (`1/3`, `1/2`, `2/3`, `100%`)
//!   - Window gaps (`4..=32px`, 4px steps) and Focus Ring width (`1..=4px`)
//!   - Focus-follows-mouse switch, animations toggle, and animation slowdown multiplier (`0.50x..=2.00x`)
//!   - Transactional save via `DesktopSettingsKdl::save_validated` (`niri validate -c`) + live reload.
//! - **Explicitly does NOT touch**: Never writes `conf/display-settings.kdl` or `conf/input.kdl`,
//!   and never writes KDL files in `read_only_mode` or unit tests.
//! - **Fault-isolation & safety boundaries**: Any `niri validate -c` failure rolls back the target
//!   KDL fragment atomically and surfaces an error badge/toast without breaking compositor state.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopSettingsKdl, NiriAction};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
    set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"display-tiling"` for Sub-Tab 3 (`"layout"`, `布局与动效`).
pub(super) fn build_niri_layout_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (tile_card, tile_actions, tile_body) = build_section_card(
        tr(
            loc,
            "Niri 滚动平铺布局与过渡动效",
            "Niri Scrolling Tiling & Animations",
        ),
        Some(tr(
            loc,
            "配置默认列宽比例、窗口间距、焦点环宽度、鼠标跟随焦点与动画倍率，保存前自动执行语法校验。",
            "Configure default column proportions, window gaps, focus ring, focus-follows-mouse, and animation speed.",
        )),
    );

    let desktop_cfg: Rc<RefCell<DesktopSettingsKdl>> =
        Rc::new(RefCell::new(initial.desktop_kdl.clone()));

    let desktop_badge = gtk4::Label::new(Some("desktop-settings.kdl"));
    desktop_badge.add_css_class("nd-badge");
    tile_actions.append(&desktop_badge);

    let desktop_status_badge = gtk4::Label::new(None);
    desktop_status_badge.add_css_class("nd-badge");
    desktop_status_badge.set_visible(false);
    tile_actions.append(&desktop_status_badge);

    let save_desktop_btn =
        gtk4::Button::with_label(tr(loc, "保存布局设置", "Save Layout Settings"));
    save_desktop_btn.add_css_class("nd-action-primary");
    if runtime.read_only_mode {
        save_desktop_btn.set_sensitive(false);
        save_desktop_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&save_desktop_btn);
    tile_actions.append(&save_desktop_btn);

    let layout_list = build_list();

    let prop_row = build_list_row(
        None,
        tr(loc, "默认列宽比例", "Default Column Width"),
        Some(tr(
            loc,
            "新打开窗口占据当前屏幕宽度的默认比例",
            "Default proportion of screen width for newly opened columns",
        )),
        false,
    );
    let prop_presets: [(&str, &str, &str, f64); 4] = [
        ("1/3", "1/3 三分列", "1/3 Column", 0.33333),
        ("1/2", "1/2 双分列", "1/2 Column", 0.5),
        ("2/3", "2/3 主副列", "2/3 Column", 0.66667),
        ("100%", "100% 满幅列", "100% Full Width", 1.0),
    ];
    let init_prop = desktop_cfg.borrow().default_column_width;
    let init_prop_idx = prop_presets
        .iter()
        .position(|&(_, _, _, v)| (v - init_prop).abs() < 0.03)
        .unwrap_or(1);
    let prop_opts: Vec<(usize, &str, Option<&str>)> = prop_presets
        .iter()
        .enumerate()
        .map(|(i, &(short, zh_t, en_t, _))| (i, short, Some(tr(loc, zh_t, en_t))))
        .collect();
    let prop_seg = {
        let cfg_ref = Rc::clone(&desktop_cfg);
        build_segmented(&prop_opts, init_prop_idx, move |idx| {
            cfg_ref.borrow_mut().default_column_width = prop_presets[idx].3;
        })
    };
    prop_seg.container.add_css_class("nd-tabular");
    prop_row.trailing.append(&prop_seg.container);
    layout_list.append(&prop_row.root);

    let gaps_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    gaps_row.add_css_class("nd-row");
    let init_gaps = desktop_cfg.borrow().gaps.clamp(0, 32);
    let gaps_lbl = gtk4::Label::new(Some(tr(loc, "窗口间距", "Window Gaps")));
    gaps_lbl.add_css_class("nd-row-title");
    gaps_lbl.set_width_chars(12);
    gaps_lbl.set_xalign(0.0);
    let gaps_adj = gtk4::Adjustment::new(f64::from(init_gaps), 0.0, 32.0, 1.0, 4.0, 0.0);
    let gaps_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&gaps_adj));
    gaps_scale.add_css_class("nd-tactile-slider");
    gaps_scale.set_draw_value(false);
    gaps_scale.set_hexpand(true);
    gaps_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        gaps_lbl.upcast_ref(),
    ])]);
    gaps_scale.set_tooltip_text(Some(tr(
        loc,
        "调整平铺窗口之间的像素间距 (0px–32px)",
        "Adjust tiling window gaps in pixels (0px-32px)",
    )));
    set_pointer(&gaps_scale);
    let gaps_ro = gtk4::Label::new(Some(&format!("{init_gaps}px")));
    gaps_ro.add_css_class("nd-metric-sm");
    gaps_ro.add_css_class("nd-tabular");
    gaps_ro.set_width_chars(5);
    gaps_ro.set_xalign(1.0);
    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        let ro = gaps_ro.clone();
        gaps_scale.connect_value_changed(move |sc| {
            let snapped = (sc.value().round() as u32).clamp(0, 32);
            cfg_ref.borrow_mut().gaps = snapped;
            ro.set_text(&format!("{snapped}px"));
        });
    }
    gaps_row.append(&gaps_lbl);
    gaps_row.append(&gaps_scale);
    gaps_row.append(&gaps_ro);
    layout_list.append(&gaps_row);

    let ring_row = build_list_row(
        None,
        tr(loc, "焦点环宽度", "Focus Ring Width"),
        None,
        false,
    );
    let init_ring = desktop_cfg.borrow().focus_ring_width.clamp(1, 4);
    let ring_opts: [(u32, &str, Option<&str>); 4] = [
        (1, "1px", Some(tr(loc, "1px 极细焦点环", "1px hairline focus ring"))),
        (2, "2px", Some(tr(loc, "2px 标准焦点环", "2px standard focus ring"))),
        (3, "3px", Some(tr(loc, "3px 加粗焦点环", "3px bold focus ring"))),
        (4, "4px", Some(tr(loc, "4px 醒目焦点环", "4px prominent focus ring"))),
    ];
    let ring_seg = {
        let cfg_ref = Rc::clone(&desktop_cfg);
        build_segmented(&ring_opts, init_ring, move |w_px| {
            cfg_ref.borrow_mut().focus_ring_width = w_px;
        })
    };
    ring_seg.container.add_css_class("nd-tabular");
    ring_row.trailing.append(&ring_seg.container);
    layout_list.append(&ring_row.root);

    let ffm_row = build_list_row(
        None,
        tr(loc, "焦点跟随鼠标", "Focus Follows Mouse"),
        Some(tr(
            loc,
            "鼠标指针悬停在窗口上方时自动切换焦点",
            "Focus windows automatically when the pointer enters them",
        )),
        false,
    );
    let ffm_sw = gtk4::Switch::builder()
        .active(desktop_cfg.borrow().focus_follows_mouse)
        .valign(gtk4::Align::Center)
        .build();
    ffm_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        ffm_row.title.upcast_ref(),
    ])]);
    ffm_sw.set_tooltip_text(Some(tr(
        loc,
        "鼠标指针悬停在窗口上方时自动切换焦点",
        "Focus windows automatically when the pointer enters them",
    )));
    set_pointer(&ffm_sw);
    ffm_row.trailing.append(&ffm_sw);
    layout_list.append(&ffm_row.root);

    let anim_row = build_list_row(
        None,
        tr(loc, "启用过渡动画", "Enable Animations"),
        Some(tr(
            loc,
            "开启或关闭 Niri 窗口与工作区切换动画",
            "Enable or disable Niri window and workspace transitions",
        )),
        false,
    );
    let anim_sw = gtk4::Switch::builder()
        .active(desktop_cfg.borrow().animations_enabled)
        .valign(gtk4::Align::Center)
        .build();
    anim_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        anim_row.title.upcast_ref(),
    ])]);
    anim_sw.set_tooltip_text(Some(tr(
        loc,
        "开启或关闭 Niri 窗口与工作区切换动画",
        "Enable or disable Niri window and workspace transitions",
    )));
    set_pointer(&anim_sw);
    anim_row.trailing.append(&anim_sw);
    layout_list.append(&anim_row.root);

    let speed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    speed_row.add_css_class("nd-row");
    let speed_lbl = gtk4::Label::new(Some(tr(loc, "动画时长倍率", "Animation Slowdown")));
    speed_lbl.add_css_class("nd-row-title");
    speed_lbl.set_width_chars(14);
    speed_lbl.set_xalign(0.0);
    let init_slow = desktop_cfg.borrow().animation_slowdown.clamp(0.5, 2.0);
    let speed_adj = gtk4::Adjustment::new(init_slow, 0.5, 2.0, 0.1, 0.25, 0.0);
    let speed_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&speed_adj));
    speed_scale.add_css_class("nd-tactile-slider");
    speed_scale.set_draw_value(false);
    speed_scale.set_hexpand(true);
    speed_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        speed_lbl.upcast_ref(),
    ])]);
    speed_scale.set_tooltip_text(Some(tr(
        loc,
        "调整合成器动画播放时长倍率 (0.5x–2.0x)",
        "Adjust compositor animation slowdown multiplier (0.5x-2.0x)",
    )));
    set_pointer(&speed_scale);
    let speed_ro = gtk4::Label::new(Some(&format!("{init_slow:.2}x")));
    speed_ro.add_css_class("nd-metric-sm");
    speed_ro.add_css_class("nd-tabular");
    speed_ro.set_width_chars(6);
    speed_ro.set_xalign(1.0);

    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        ffm_sw.connect_state_set(move |_, a| {
            cfg_ref.borrow_mut().focus_follows_mouse = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        anim_sw.connect_state_set(move |_, a| {
            cfg_ref.borrow_mut().animations_enabled = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        let ro = speed_ro.clone();
        speed_scale.connect_value_changed(move |sc| {
            let v = (sc.value() * 20.0).round() / 20.0;
            cfg_ref.borrow_mut().animation_slowdown = v;
            ro.set_text(&format!("{v:.2}x"));
        });
    }

    speed_row.append(&speed_lbl);
    speed_row.append(&speed_scale);
    speed_row.append(&speed_ro);
    layout_list.append(&speed_row);
    tile_body.append(&layout_list);

    {
        let rt = runtime.clone();
        let cfg_ref = Rc::clone(&desktop_cfg);
        let badge = desktop_status_badge;
        let coord_c = coord.clone();
        save_desktop_btn.connect_clicked(move |btn| {
            let snap = cfg_ref.borrow().clone();
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            btn.set_label(tr(loc, "保存中…", "Saving…"));
            badge.set_visible(true);
            set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "校验中…", "Validating…"));
            let root = rt.niri_root_config.clone();
            let target = root
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("conf/desktop-settings.kdl");
            let niri_c = rt.niri.clone();
            let badge_done = badge.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let res = snap.save_validated(&root, &target).await;
                    let reload_err = if res.is_ok()
                        && let Some(c) = niri_c
                    {
                        c.action(NiriAction::LoadConfigFile { path: None })
                            .await
                            .err()
                            .map(|e| e.to_string())
                    } else {
                        None
                    };
                    res.map(|()| reload_err).map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_label(tr(loc, "保存布局设置", "Save Layout Settings"));
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(None) => {
                            let msg = tr(loc, "已保存并校验", "Saved & Validated");
                            set_badge_state(&badge_done, BadgeKind::Ok, msg);
                            badge_done.set_tooltip_text(Some("conf/desktop-settings.kdl"));
                            coord_done.toast(tr(
                                loc,
                                "Niri 布局配置已保存并通过校验。",
                                "Niri layout settings saved and validated.",
                            ));
                        }
                        Ok(Some(reload_err)) => {
                            let msg = tr(loc, "已保存 · 重载失败", "Saved · Reload Failed");
                            set_badge_state(&badge_done, BadgeKind::Warn, msg);
                            badge_done.set_tooltip_text(Some(&reload_err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => {
                                    format!("已保存 desktop-settings.kdl，但实时重载失败：{reload_err}")
                                }
                                UiLocale::EnUs => format!(
                                    "Saved desktop-settings.kdl, but live reload failed: {reload_err}"
                                ),
                            });
                        }
                        Err(err) => {
                            let msg = tr(loc, "校验未通过已回滚", "Validation Rolled Back");
                            set_badge_state(&badge_done, BadgeKind::Err, msg);
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("保存布局设置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving layout settings: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }

    tile_card
}
