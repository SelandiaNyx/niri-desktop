//! GTK4 list-row and control builders for `shell_layout`.
//!
//! - **What this file owns**: Construction of the `"Rail & Geometry"` segmented-control group
//!   ([`build_rail_geometry_list`]) and the `"Visuals & Motion"` toggle-switch group
//!   ([`build_effects_list`]), returning typed handle structs for `wiring`.
//! - **Does NOT own**: Effect/Niri switch persistence wiring (`wiring.rs`), theme updater
//!   registration (`wiring.rs`), or card header/status chrome (`mod.rs`).
//! - **Safety boundaries**: Read-only preview mode disables the Niri compositor animation switch
//!   at build time. All rows attach accessible `LabelledBy` relations and descriptive tooltips.

use gtk4::prelude::*;
use niridesk_design::{CornerProfile, tr};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};

use super::super::AppearanceSyncHooks;
use super::helpers::{is_frosted_opacity, rail_style_tooltip};
use crate::domains::{
    DomainCoordinator, SegmentedControl, build_list, build_list_row, build_segmented, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

/// Built widget handles for the `"Rail & Geometry"` list group.
pub(super) struct LayoutControls {
    pub(super) layout_list: gtk4::Box,
    pub(super) style_seg: SegmentedControl<RailStyle>,
    pub(super) edge_seg: SegmentedControl<DockEdge>,
    pub(super) corner_seg: SegmentedControl<CornerProfile>,
}

/// Built widget handles for the `"Visuals & Motion"` toggle-switch list group.
pub(super) struct EffectsControls {
    pub(super) effects_list: gtk4::Box,
    pub(super) tele_island_switch: gtk4::Switch,
    pub(super) motion_switch: gtk4::Switch,
    pub(super) niri_anim_switch: gtk4::Switch,
    pub(super) frosted_switch: gtk4::Switch,
}

fn make_toggle_row(
    title_txt: &str,
    desc_txt: &str,
    init_active: bool,
    tip: &str,
) -> (gtk4::Widget, gtk4::Switch) {
    let lr = build_list_row(None, title_txt, Some(desc_txt), false);
    if let Some(ref sub) = lr.subtitle {
        sub.set_wrap(true);
    }
    let sw = gtk4::Switch::builder()
        .active(init_active)
        .valign(gtk4::Align::Center)
        .build();
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[lr
        .title
        .upcast_ref()])]);
    sw.set_tooltip_text(Some(tip));
    set_pointer(&sw);
    lr.trailing.append(&sw);
    (lr.root, sw)
}

/// Build the `"Rail & Geometry"` hairline-grouped list containing rail style, 4-way dock edge,
/// UI language, and structural corner profile segmented controls.
pub(super) fn build_rail_geometry_list(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    init_cfg: &ActiveThemeConfig,
    loc: UiLocale,
) -> LayoutControls {
    let layout_list = build_list();

    let style_lr = build_list_row(None, tr(loc, "侧栏形态", "Rail Layout"), None, false);
    let style_opts: Vec<(RailStyle, &str, Option<&str>)> = RailStyle::ALL
        .iter()
        .map(|&style| (style, style.label(loc), Some(rail_style_tooltip(style, loc))))
        .collect();
    let style_seg = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        build_segmented(&style_opts, init_cfg.rail_style, move |target_style| {
            rt.theme_state.borrow_mut().rail_style = target_style;
            hooks_c.sync_rail_style_change(&rt, &coord_c);
        })
    };
    style_lr.trailing.append(&style_seg.container);
    layout_list.append(&style_lr.root);

    let edge_lr = build_list_row(None, tr(loc, "侧栏停靠方向", "Dock Position"), None, false);
    let edge_opts: Vec<(DockEdge, &str, Option<&str>)> = DockEdge::ALL
        .iter()
        .map(|&e| (e, e.label(loc), None))
        .collect();
    let edge_seg = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        build_segmented(&edge_opts, init_cfg.rail_edge, move |target_edge| {
            rt.theme_state.borrow_mut().rail_edge = target_edge;
            hooks_c.sync_theme_change(&rt, &coord_c, true);
        })
    };
    edge_lr.trailing.append(&edge_seg.container);
    layout_list.append(&edge_lr.root);

    let lang_lr = build_list_row(None, tr(loc, "界面语言", "Interface language"), Some(tr(loc,
        "只更改桌面界面，保留系统语言。",
        "Changes the desktop interface and keeps the system language.")), false);
    if let Some(subtitle) = &lang_lr.subtitle { subtitle.set_wrap(true); }
    let lang_opts = [
        (
            UiLocale::ZhCn,
            tr(loc, "简体中文", "Simplified Chinese"),
            None,
        ),
        (UiLocale::EnUs, tr(loc, "英文", "English"), None),
    ];
    let lang_seg = {
        let coord_c = coord.clone();
        build_segmented(&lang_opts, loc, move |target_loc| {
            coord_c.request_locale_switch(target_loc);
        })
    };
    let picker = lang_seg.downgrade();
    *coord.language_selection_hook.borrow_mut() = Some(std::rc::Rc::new(move |locale| {
        picker.set_active(locale);
    }));
    lang_lr.trailing.append(&lang_seg.container);
    if !runtime.read_only_mode {
        attach_language_undo(runtime, coord, &lang_lr.trailing, loc);
    }
    layout_list.append(&lang_lr.root);

    let corner_lr = build_list_row(None, tr(loc, "几何圆角风格", "Corner Profile"), None, false);
    let corner_opts: Vec<(CornerProfile, &str, Option<&str>)> = CornerProfile::ALL
        .iter()
        .map(|&p| (p, p.label(loc), None))
        .collect();
    let corner_seg = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        build_segmented(
            &corner_opts,
            init_cfg.resolved.corner_profile,
            move |prof| {
                rt.theme_state.borrow_mut().corner_override = Some(prof);
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            },
        )
    };
    corner_lr.trailing.append(&corner_seg.container);
    layout_list.append(&corner_lr.root);

    LayoutControls {
        layout_list,
        style_seg,
        edge_seg,
        corner_seg,
    }
}

/// Build the `"Visuals & Motion"` hairline-grouped list containing telemetry island,
/// reduced motion, Niri compositor animations, and frosted glass translucency switches.
pub(super) fn build_effects_list(
    init_cfg: &ActiveThemeConfig,
    initial: &StudioInitialData,
    read_only_mode: bool,
    loc: UiLocale,
) -> EffectsControls {
    let effects_list = build_list();

    let (tele_island_row, tele_island_switch) = make_toggle_row(
        tr(loc, "显示侧栏硬件遥测岛", "Show Rail Hardware Telemetry"),
        tr(
            loc,
            "在多段悬浮岛模式下独立展示 CPU、GPU、内存与网络实时微仪表；关闭后桌面更留白纯净。",
            "Show the dedicated CPU, GPU, memory, and network Instrument Strip island; hide for maximum wallpaper clarity.",
        ),
        init_cfg.rail_show_telemetry,
        tr(
            loc,
            "控制侧栏硬件遥测模块的显示或隐藏",
            "Show or hide the hardware telemetry island on Spatial Rail",
        ),
    );
    effects_list.append(&tele_island_row);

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
    effects_list.append(&motion_row);

    let (niri_anim_row, niri_anim_switch) = make_toggle_row(
        tr(
            loc,
            "Niri 合成器窗口与工作区动画",
            "Niri Compositor Animations",
        ),
        tr(
            loc,
            "控制 Niri 合成器平铺窗口移动、缩放与工作区切换的弹簧动画（写入并校验 desktop-settings.kdl）。",
            "Enable spring animations for Niri windows and workspaces (validated via conf/desktop-settings.kdl).",
        ),
        initial.desktop_kdl.animations_enabled,
        if read_only_mode {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            tr(
                loc,
                "切换 Niri 窗口与工作区过渡动画并即时重载",
                "Toggle Niri compositor animations and reload live",
            )
        },
    );
    if read_only_mode {
        niri_anim_switch.set_sensitive(false);
    }
    effects_list.append(&niri_anim_row);

    let (blur_row, frosted_switch) = make_toggle_row(
        tr(
            loc,
            "毛玻璃半透明背景与模糊",
            "Frosted Glass Translucency & Blur",
        ),
        tr(
            loc,
            "在面板表面启用半透明层级以透出 Niri 背景模糊；关闭后切换为 100% 纯净不透明表面。",
            "Keep translucent surfaces for Niri compositor backdrop blur; disable for 100% solid opaque panels.",
        ),
        is_frosted_opacity(init_cfg),
        tr(
            loc,
            "在主题校准的毛玻璃半透明层级与 100% 纯净不透明之间切换",
            "Toggle between calibrated frosted glass translucency and 100% solid opacity",
        ),
    );
    effects_list.append(&blur_row);

    EffectsControls {
        effects_list,
        tele_island_switch,
        motion_switch,
        niri_anim_switch,
        frosted_switch,
    }
}

/// Recheck on each visit. An edit made by the CLI or the clock card can
/// consume the same receipt. The worker verifies it again at commit time.
fn attach_language_undo(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    row: &gtk4::Box,
    loc: UiLocale,
) {
    use std::{cell::RefCell, rc::Rc};
    use niridesk_sys::LanguageDocument;
    let undo = gtk4::Button::from_icon_name("edit-undo-symbolic");
    let label = tr(loc, "撤销上次界面语言变更", "Undo the last interface language change");
    undo.set_tooltip_text(Some(label));
    undo.update_property(&[gtk4::accessible::Property::Label(label)]);
    undo.set_sensitive(false);
    set_pointer(&undo);
    row.append(&undo);
    let receipt = Rc::new(RefCell::new(None));
    let ticket = Rc::new(std::cell::Cell::new(0u64));
    let rt = runtime.clone();
    let slot = receipt.clone();
    undo.connect_map(move |button| {
        let generation = ticket.get().saturating_add(1);
        ticket.set(generation);
        let guard = ticket.clone();
        let slot = slot.clone();
        slot.borrow_mut().take();
        button.set_sensitive(false);
        let weak = button.downgrade();
        rt.spawn_on_main(async move {
            tokio::task::spawn_blocking(LanguageDocument::open).await.ok()?.ok()
        }, move |document| {
            if guard.get() != generation { return; }
            let Some(button) = weak.upgrade().filter(|w| w.is_mapped()) else { return };
            let Some(doc) = document.filter(|doc| {
                UiLocale::from_code(&doc.values().ui_language) == loc
                    && doc.undo_preview().is_some_and(|old| UiLocale::from_code(&old.ui_language) != loc)
            }) else { return };
            *slot.borrow_mut() = Some(doc);
            button.set_sensitive(true);
        });
    });
    let hook = coord.language_undo_hook.clone();
    undo.connect_clicked(move |button| {
        let callback = hook.borrow().clone();
        if let Some(callback) = callback && let Some(doc) = receipt.borrow_mut().take() {
            button.set_sensitive(false);
            callback(doc);
        }
    });
}
