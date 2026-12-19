//! Domain 1 Sub-tab 2 (`"layout"`) — 4-Way Nyx Rail Dock, Live UI Language Switcher,
//! Corner Profile Toggles, Compositor Animations & Backdrop Frosted Blur (`"appearance-shell-layout"`).
//!
//! - **Owns**:
//!   1. 4-way `DockEdge` (`Left` / `Right` / `Top` / `Bottom`) sending `SetDockEdge` + `ReloadTheme`.
//!   2. Live single-language UI switcher (`简体中文` / `English`) via `coord.request_locale_switch`.
//!   3. Structural Corner Profile quick switcher (`CornerProfile::ALL`), synchronized with Sub-tab 1.
//!   4. Interface `Reduced Motion` switch, Niri compositor window/workspace animations switch
//!      (validated `conf/desktop-settings.kdl`), and frosted surface translucency status badge
//!      (reflecting whether `studio_opacity < 0.99`).
//! - **Does NOT own**: Theme presets/archetypes (`themes_presets.rs`), system fonts/icons/cursors
//!   (`fonts_sync.rs`), or identity/account (`identity_account.rs`).
//! - **Fault-isolation & safety boundaries**: Niri KDL writes are gated via `niri validate -c`;
//!   surface translucency badges read resolved theme state locally and degrade cleanly headless.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::{CornerProfile, tr};
use selandia_ipc::{DockEdge, RailStyle, UiLocale};
use selandia_sys::{DesktopSettingsKdl, NiriAction};

use super::AppearanceSyncHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

fn format_layout_summary(cfg: &ActiveThemeConfig) -> String {
    let op_pct = (cfg
        .opacity_override
        .unwrap_or(cfg.resolved.elevation.studio_opacity)
        * 100.0)
        .round();
    match cfg.locale {
        UiLocale::ZhCn => format!(
            "侧栏形态：{} · 遥测岛：{} · 停靠：{} · 圆角：{} · 动画：{} · 不透明度：{op_pct:.0}%",
            cfg.rail_style.label(cfg.locale),
            if cfg.rail_show_telemetry { "显示" } else { "隐藏" },
            cfg.rail_edge.label(cfg.locale),
            cfg.resolved.corner_profile.label(cfg.locale),
            if cfg.reduced_motion { "减弱" } else { "标准" }
        ),
        UiLocale::EnUs => format!(
            "Rail: {} · Telemetry: {} · Dock: {} · Corners: {} · Motion: {} · Opacity: {op_pct:.0}%",
            cfg.rail_style.label(cfg.locale),
            if cfg.rail_show_telemetry { "Shown" } else { "Hidden" },
            cfg.rail_edge.label(cfg.locale),
            cfg.resolved.corner_profile.label(cfg.locale),
            if cfg.reduced_motion { "Reduced" } else { "Standard" }
        ),
    }
}

/// Build Card `"appearance-shell-layout"` for 4-way rail dock, language, corner profile,
/// animations, and frosted backdrop blur controls.
pub(super) fn build_shell_layout_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();

    let (card, actions, body) = build_section_card(
        tr(loc, "侧栏停靠、界面语言与动效", "Rail Dock, Language & Visual Motion"),
        Some(tr(
            loc,
            "控制 Nyx 桌面侧栏四向边缘停靠、纯单语界面切换、几何圆角风格、合成器动效与毛玻璃半透明背景。",
            "Configure 4-edge Nyx Rail docking, strict single-language UI switching, corner geometry, compositor animations, and frosted surface translucency.",
        )),
    );

    let init_frosted = init_cfg
        .opacity_override
        .unwrap_or(init_cfg.resolved.elevation.studio_opacity)
        < 0.99;
    let blur_probe_badge = gtk4::Label::new(Some(if init_frosted {
        tr(loc, "毛玻璃已开启", "Frosted Active")
    } else {
        tr(loc, "纯净不透明", "Solid Opaque")
    }));
    blur_probe_badge.add_css_class("nyx-badge");
    if init_frosted {
        blur_probe_badge.add_css_class("nyx-badge-ok");
    }
    actions.append(&blur_probe_badge);

    // 1. Rail Style (Floating Multi-Islands vs Unified Spine), 4-Way Dock & UI Language
    let dock_lang_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    dock_lang_pane.add_css_class("nyx-subcard");

    let style_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    style_row.set_hexpand(true);
    let style_lbl = gtk4::Label::new(Some(tr(loc, "侧栏形态", "Rail Layout")));
    style_lbl.add_css_class("nyx-caption");
    style_row.append(&style_lbl);

    let style_buttons: Rc<RefCell<Vec<(RailStyle, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for style in RailStyle::ALL {
        let btn = make_pill_button(style.label(loc), init_cfg.rail_style == style);
        let tip = match (style, loc) {
            (RailStyle::FloatingIslands, UiLocale::ZhCn) => {
                "多段独立毛玻璃悬浮岛，岛间完全透出原始壁纸并支持穿透点击"
            }
            (RailStyle::UnifiedSpine, UiLocale::ZhCn) => "传统三段式连续通栏边条",
            (RailStyle::FloatingIslands, UiLocale::EnUs) => {
                "Independent floating glass islands exposing raw wallpaper between segments"
            }
            (RailStyle::UnifiedSpine, UiLocale::EnUs) => "Classic continuous full-edge spine bar",
        };
        btn.set_tooltip_text(Some(tip));
        style_row.append(&btn);
        style_buttons.borrow_mut().push((style, btn));
    }
    dock_lang_pane.append(&style_row);

    let flow_top = gtk4::FlowBox::builder()
        .min_children_per_line(1)
        .max_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(16)
        .row_spacing(8)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let edge_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let edge_lbl = gtk4::Label::new(Some(tr(loc, "侧栏停靠方向", "Dock Position")));
    edge_lbl.add_css_class("nyx-caption");
    edge_box.append(&edge_lbl);

    let edge_buttons: Rc<RefCell<Vec<(DockEdge, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for edge in DockEdge::ALL {
        let btn = make_pill_button(edge.label(loc), init_cfg.rail_edge == edge);
        edge_box.append(&btn);
        edge_buttons.borrow_mut().push((edge, btn));
    }

    let lang_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let lang_lbl = gtk4::Label::new(Some(tr(loc, "界面语言", "Language")));
    lang_lbl.add_css_class("nyx-caption");
    let btn_lang_zh = make_pill_button(
        tr(loc, "简体中文", "Simplified Chinese"),
        loc == UiLocale::ZhCn,
    );
    let btn_lang_en = make_pill_button(tr(loc, "英文", "English"), loc == UiLocale::EnUs);
    lang_box.append(&lang_lbl);
    lang_box.append(&btn_lang_zh);
    lang_box.append(&btn_lang_en);

    flow_top.insert(&edge_box, -1);
    flow_top.insert(&lang_box, -1);
    let mut flow_idx = 0;
    while let Some(child) = flow_top.child_at_index(flow_idx) {
        child.set_focusable(false);
        flow_idx += 1;
    }
    dock_lang_pane.append(&flow_top);

    // 2. Corner Profile quick switcher (synchronized with Sub-tab 1 Archetype cards)
    let corner_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    corner_row.set_hexpand(true);
    let corner_lbl = gtk4::Label::new(Some(tr(loc, "几何圆角风格", "Corner Profile")));
    corner_lbl.add_css_class("nyx-caption");
    corner_row.append(&corner_lbl);

    let corner_buttons: Rc<RefCell<Vec<(CornerProfile, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for profile in CornerProfile::ALL {
        let btn = make_pill_button(
            profile.label(loc),
            init_cfg.resolved.corner_profile == profile,
        );
        corner_row.append(&btn);
        corner_buttons.borrow_mut().push((profile, btn));
    }
    dock_lang_pane.append(&corner_row);
    body.append(&dock_lang_pane);

    // 3. Motion, Compositor Animations & Frosted Translucency/Blur Controls
    let effects_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    effects_pane.add_css_class("nyx-subcard");

    let make_toggle_row = |title_txt: &str, desc_txt: &str, init_active: bool, tip: &str| {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.set_hexpand(true);
        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);
        let title_lbl = gtk4::Label::new(Some(title_txt));
        title_lbl.add_css_class("nyx-nav-title");
        title_lbl.set_halign(gtk4::Align::Start);
        let desc_lbl = gtk4::Label::new(Some(desc_txt));
        desc_lbl.add_css_class("nyx-caption");
        desc_lbl.set_halign(gtk4::Align::Start);
        desc_lbl.set_xalign(0.0);
        desc_lbl.set_wrap(true);
        text_col.append(&title_lbl);
        text_col.append(&desc_lbl);

        let sw = gtk4::Switch::builder()
            .active(init_active)
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            title_lbl.upcast_ref(),
        ])]);
        sw.set_tooltip_text(Some(tip));
        set_pointer(&sw);

        row.append(&text_col);
        row.append(&sw);
        (row, sw)
    };

    let (tele_island_row, tele_island_switch) = make_toggle_row(
        tr(loc, "显示侧栏硬件遥测岛", "Show Rail Hardware Telemetry"),
        tr(
            loc,
            "在多段悬浮岛模式下独立展示 CPU、GPU、内存与网络实时微仪表；关闭后桌面更留白纯净。",
            "Show the dedicated CPU, GPU, memory, and network micro-meter island; hide for maximum wallpaper clarity.",
        ),
        init_cfg.rail_show_telemetry,
        tr(
            loc,
            "控制侧栏硬件遥测模块的显示或隐藏",
            "Show or hide the hardware telemetry island on Nyx Rail",
        ),
    );
    effects_pane.append(&tele_island_row);

    let (motion_row, motion_switch) = make_toggle_row(
        tr(loc, "减弱界面动态效果", "Reduced Motion"),
        tr(
            loc,
            "关闭桌面外壳、Studio 与锁屏的过渡动画并缩短提示展示延迟。",
            "Disable smooth CSS/revealer transitions across Studio, Shell, and Lockscreen.",
        ),
        init_cfg.reduced_motion,
        tr(
            loc,
            "开启后降低动效幅度，提升响应直觉",
            "Reduce interface animations for instant transitions",
        ),
    );
    effects_pane.append(&motion_row);

    let (niri_anim_row, niri_anim_switch) = make_toggle_row(
        tr(loc, "Niri 合成器窗口与工作区动画", "Niri Compositor Animations"),
        tr(
            loc,
            "控制 Niri 合成器平铺窗口移动、缩放与工作区切换的弹簧动画（写入并校验 desktop-settings.kdl）。",
            "Enable spring animations for Niri windows and workspaces (validated via conf/desktop-settings.kdl).",
        ),
        initial.desktop_kdl.animations_enabled,
        if runtime.read_only_mode {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            tr(
                loc,
                "切换 Niri 窗口与工作区过渡动画并即时重载",
                "Toggle Niri compositor animations and reload live",
            )
        },
    );
    if runtime.read_only_mode {
        niri_anim_switch.set_sensitive(false);
    }
    effects_pane.append(&niri_anim_row);

    let init_frosted = init_cfg
        .opacity_override
        .unwrap_or(init_cfg.resolved.elevation.studio_opacity)
        < 0.99;
    let (blur_row, frosted_switch) = make_toggle_row(
        tr(loc, "毛玻璃半透明背景与模糊", "Frosted Glass Translucency & Blur"),
        tr(
            loc,
            "在面板表面启用半透明层级以透出 Niri 背景模糊；关闭后切换为 100% 纯净不透明表面。",
            "Keep translucent surfaces for Niri compositor backdrop blur; disable for 100% solid opaque panels.",
        ),
        init_frosted,
        tr(
            loc,
            "在主题校准的毛玻璃半透明层级与 100% 纯净不透明之间切换",
            "Toggle between calibrated frosted glass translucency and 100% solid opacity",
        ),
    );
    effects_pane.append(&blur_row);
    body.append(&effects_pane);

    let status_lbl = gtk4::Label::new(Some(&format_layout_summary(&init_cfg)));
    status_lbl.add_css_class("nyx-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    // Wire RailStyle (Floating Islands vs Unified Spine)
    for (style, btn) in style_buttons.borrow().iter() {
        let target_style = *style;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().rail_style = target_style;
            hooks_c.sync_rail_style_change(&rt, &coord_c);
        });
    }

    // Wire 4-Way DockEdge
    for (edge, btn) in edge_buttons.borrow().iter() {
        let target_edge = *edge;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().rail_edge = target_edge;
            hooks_c.sync_theme_change(&rt, &coord_c, true);
        });
    }

    // Wire UI Language Switcher (`简体中文` / `English`)
    {
        let coord_c = coord.clone();
        btn_lang_zh.connect_clicked(move |_| {
            coord_c.request_locale_switch(UiLocale::ZhCn);
        });
    }
    {
        let coord_c = coord.clone();
        btn_lang_en.connect_clicked(move |_| {
            coord_c.request_locale_switch(UiLocale::EnUs);
        });
    }

    // Wire Corner Profile quick pills
    for (profile, btn) in corner_buttons.borrow().iter() {
        let prof = *profile;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().corner_override = Some(prof);
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    // Wire Telemetry Island, Reduced Motion & Frosted Blur switches (guarded against bidirectional feedback)
    let updating_switches = Rc::new(Cell::new(false));
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(&updating_switches);
        tele_island_switch.connect_state_set(move |_, show| {
            if !guard_ref.get() {
                rt.theme_state.borrow_mut().rail_show_telemetry = show;
                hooks_c.sync_rail_style_change(&rt, &coord_c);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(&updating_switches);
        motion_switch.connect_state_set(move |_, active| {
            if !guard_ref.get() {
                rt.theme_state.borrow_mut().reduced_motion = active;
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(&updating_switches);
        frosted_switch.connect_state_set(move |_, frosted| {
            if !guard_ref.get() {
                rt.theme_state.borrow_mut().opacity_override = if frosted { None } else { Some(1.0) };
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }

    // Wire Niri Compositor Animations switch (`conf/desktop-settings.kdl`, validated via `niri validate -c`)
    let updating_niri_anim = Rc::new(Cell::new(false));
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let guard_ref = Rc::clone(&updating_niri_anim);

        niri_anim_switch.connect_state_set(move |sw, want| {
            if guard_ref.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let root = rt.niri_root_config.clone();
            let target = root
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("conf/desktop-settings.kdl");
            let niri_c = rt.niri.clone();
            let sw_done = sw.clone();
            let guard_done = Rc::clone(&guard_ref);
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let mut cfg = DesktopSettingsKdl::load_from(&target)?;
                    cfg.animations_enabled = want;
                    cfg.save_validated(&root, &target).await?;
                    if let Some(client) = niri_c
                        && let Err(err) = client.action(NiriAction::LoadConfigFile { path: None }).await
                    {
                        tracing::warn!(%err, "niri LoadConfigFile after animations toggle failed");
                    }
                    Ok::<bool, selandia_sys::SystemOpsError>(want)
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok(enabled) => {
                            guard_done.set(true);
                            sw_done.set_active(enabled);
                            sw_done.set_state(enabled);
                            guard_done.set(false);
                            let msg = if enabled {
                                tr(
                                    loc,
                                    "已开启 Niri 合成器窗口与工作区动画。",
                                    "Enabled Niri compositor window and workspace animations.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭 Niri 合成器窗口与工作区动画。",
                                    "Disabled Niri compositor window and workspace animations.",
                                )
                            };
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            guard_done.set(true);
                            sw_done.set_active(!want);
                            sw_done.set_state(!want);
                            guard_done.set(false);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("更新 Niri 动画配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating Niri animations: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    // Register synchronized UI updater
    {
        let style_ref = Rc::clone(&style_buttons);
        let edge_ref = Rc::clone(&edge_buttons);
        let corner_ref = Rc::clone(&corner_buttons);
        let tele_w = tele_island_switch;
        let motion_w = motion_switch;
        let frosted_w = frosted_switch;
        let blur_badge_w = blur_probe_badge;
        let guard_w = updating_switches;
        let st_w = status_lbl;

        hooks.register_theme_updater(move |cfg| {
            for (style, btn) in style_ref.borrow().iter() {
                set_pill_active(btn, *style == cfg.rail_style);
            }
            for (edge, btn) in edge_ref.borrow().iter() {
                set_pill_active(btn, *edge == cfg.rail_edge);
            }
            for (prof, btn) in corner_ref.borrow().iter() {
                set_pill_active(btn, *prof == cfg.resolved.corner_profile);
            }

            guard_w.set(true);
            if tele_w.is_active() != cfg.rail_show_telemetry {
                tele_w.set_active(cfg.rail_show_telemetry);
            }
            if motion_w.is_active() != cfg.reduced_motion {
                motion_w.set_active(cfg.reduced_motion);
            }
            let frosted = cfg
                .opacity_override
                .unwrap_or(cfg.resolved.elevation.studio_opacity)
                < 0.99;
            if frosted_w.is_active() != frosted {
                frosted_w.set_active(frosted);
            }
            guard_w.set(false);

            if frosted {
                set_badge_state(
                    &blur_badge_w,
                    BadgeKind::Ok,
                    tr(cfg.locale, "毛玻璃已开启", "Frosted Active"),
                );
            } else {
                set_badge_state(
                    &blur_badge_w,
                    BadgeKind::Neutral,
                    tr(cfg.locale, "纯净不透明", "Solid Opaque"),
                );
            }

            st_w.set_text(&format_layout_summary(cfg));
        });
    }

    card
}
