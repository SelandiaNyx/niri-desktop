//! Domain 3 Submodule — Niri Overview & Edge Gestures Configuration Card
//! (`display-overview-gestures` inside Sub-Tab 3 `"layout"`).
//!
//! - **What this file owns**:
//!   1. Pure finite-guarded clamping helpers [`clamp_overview_zoom`] (`0.25..=1.0`, step `0.01`)
//!      and [`clamp_dnd_trigger_px`] (`1..=500` px) shared by widget initialization and callbacks.
//!   2. Structured controls for `OverviewSettingsKdl` (`conf/desktop-settings.kdl`: zoom, optional
//!      backdrop color, workspace shadow, live Toggle Overview button) and `GesturesSettingsKdl`
//!      (`conf/input.kdl`: 4-corner hot-corners, `dnd-edge-view-scroll`, `dnd-edge-workspace-switch`).
//! - **Explicitly does NOT touch**: Never writes `conf/display-settings.kdl` or `conf/workspaces.kdl`.
//! - **Fault-isolation & safety boundaries**: Reloads and validates both `DesktopSettingsKdl` and
//!   `InputSettingsKdl` before writing either file, best-effort restores `desktop-settings.kdl` if
//!   writing `input.kdl` fails, validates via `niri validate -c`, breaks widget strong-ref cycles
//!   via `glib::WeakRef`, and skips disk/IPC writes in `read_only_mode`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopSettingsKdl, GesturesSettingsKdl, InputSettingsKdl, NiriAction, NiriClient,
    OverviewSettingsKdl, SystemOpsError,
};

use super::monitors_canvas::sanitize_error_text;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_list_row, build_section_card,
    build_segmented, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Overview zoom bounds (matching `OverviewSettingsKdl::validate_ranges`), snap step `0.01`, and fallback.
const OVERVIEW_ZOOM_MIN: f64 = 0.25;
const OVERVIEW_ZOOM_MAX: f64 = 1.0;
const OVERVIEW_ZOOM_STEPS_PER_UNIT: f64 = 100.0;
const OVERVIEW_ZOOM_FALLBACK: f64 = 0.5;

/// Drag-and-drop edge trigger dimension bounds (px) and matching schema defaults.
const DND_TRIGGER_MIN_PX: u32 = 1;
const DND_TRIGGER_MAX_PX: u32 = 500;
const DND_DEFAULT_VIEW_SCROLL_WIDTH_PX: u32 = 30;
const DND_DEFAULT_WORKSPACE_HEIGHT_PX: u32 = 50;

/// Clamp and snap a raw overview zoom factor into `0.25..=1.0` (`0.01` step), returning `0.5` for
/// non-finite input.
///
/// Clamping in `f64` *before* multiplying by `100.0` prevents `f64::MAX` overflow.
pub(super) fn clamp_overview_zoom(raw: f64) -> f64 {
    if !raw.is_finite() {
        return OVERVIEW_ZOOM_FALLBACK;
    }
    let clamped = raw.clamp(OVERVIEW_ZOOM_MIN, OVERVIEW_ZOOM_MAX);
    ((clamped * OVERVIEW_ZOOM_STEPS_PER_UNIT).round() / OVERVIEW_ZOOM_STEPS_PER_UNIT)
        .clamp(OVERVIEW_ZOOM_MIN, OVERVIEW_ZOOM_MAX)
}

/// Round and clamp a DnD edge trigger threshold into `1..=500` px, returning clamped `fallback`
/// for non-finite input.
pub(super) fn clamp_dnd_trigger_px(raw: f64, fallback: u32) -> u32 {
    if !raw.is_finite() {
        return fallback.clamp(DND_TRIGGER_MIN_PX, DND_TRIGGER_MAX_PX);
    }
    raw.round()
        .clamp(f64::from(DND_TRIGGER_MIN_PX), f64::from(DND_TRIGGER_MAX_PX)) as u32
}

/// Apply pending overview and gesture edits onto loaded configs and validate both before any write.
pub(super) fn prepare_overview_gestures_pair(
    orig_desk: &DesktopSettingsKdl,
    orig_input: &InputSettingsKdl,
    next_ov: OverviewSettingsKdl,
    next_gest: GesturesSettingsKdl,
) -> Result<(DesktopSettingsKdl, InputSettingsKdl), SystemOpsError> {
    let mut desk = orig_desk.clone();
    desk.overview = next_ov;
    let mut input = orig_input.clone();
    input.gestures = next_gest;
    desk.validate_ranges()?;
    input.validate_ranges()?;
    Ok((desk, input))
}

/// Build Card `"display-overview-gestures"` for Domain 3 Sub-Tab `"layout"`.
pub(super) fn build_overview_gestures_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "总览视图与边缘手势", "Overview & Edge Gestures"),
        Some(tr(
            loc,
            "配置工作区总览缩放、背景色与阴影，以及四角热角和拖拽边缘滚动手势；保存前自动执行语法校验。",
            "Configure workspace overview zoom, backdrop color, and shadows plus hot corners and drag edge gestures with pre-save validation.",
        )),
    );

    let status_badge = gtk4::Label::new(None);
    status_badge.add_css_class("nd-badge");
    status_badge.set_visible(false);
    actions.append(&status_badge);

    let preview_ov_btn = gtk4::Button::with_label(tr(loc, "预览总览", "Toggle Overview"));
    preview_ov_btn.add_css_class("nd-pill-btn");
    preview_ov_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&preview_ov_btn);
    {
        let rt = runtime.clone();
        preview_ov_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            rt.spawn_on_main(
                async move {
                    let client = NiriClient::from_env()?;
                    client.toggle_overview().await
                },
                |_| {},
            );
        });
    }
    actions.append(&preview_ov_btn);

    let save_btn = gtk4::Button::with_label(tr(loc, "保存总览与手势", "Save Settings"));
    save_btn.add_css_class("nd-action-primary");
    save_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&save_btn);
    actions.append(&save_btn);

    let ov_state = Rc::new(RefCell::new(initial.desktop_kdl.overview.clone()));
    let gest_state = Rc::new(RefCell::new(initial.input_kdl.gestures.clone()));

    let list = build_list();

    // 1. Overview zoom slider (0.25..=1.00) + Reset-to-default toggle
    let zoom_row = build_list_row(
        Some("view-grid-symbolic"),
        tr(loc, "总览缩放比例", "Overview Zoom"),
        Some(tr(
            loc,
            "控制进入工作区总览时的画布缩小倍率（0.25 至 1.00）",
            "Scale factor when entering workspace overview (0.25 to 1.00)",
        )),
        false,
    );
    let init_zoom = clamp_overview_zoom(ov_state.borrow().zoom.unwrap_or(OVERVIEW_ZOOM_FALLBACK));
    let zoom_scale = gtk4::Scale::with_range(
        gtk4::Orientation::Horizontal,
        OVERVIEW_ZOOM_MIN,
        OVERVIEW_ZOOM_MAX,
        0.05,
    );
    zoom_scale.set_size_request(140, -1);
    zoom_scale.set_draw_value(true);
    zoom_scale.set_digits(2);
    zoom_scale.set_value(init_zoom);
    let zoom_default_sw = gtk4::Switch::builder()
        .active(ov_state.borrow().zoom.is_some())
        .sensitive(!runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    zoom_scale.set_sensitive(!runtime.read_only_mode && zoom_default_sw.is_active());
    set_pointer(&zoom_default_sw);
    // Use WeakRef on both sides to break the `zoom_default_sw <-> zoom_scale` strong-ref cycle.
    {
        let st = Rc::clone(&ov_state);
        let sc = zoom_scale.downgrade();
        let ro = runtime.read_only_mode;
        zoom_default_sw.connect_state_set(move |_, active| {
            if let Some(scale) = sc.upgrade() {
                scale.set_sensitive(!ro && active);
                st.borrow_mut().zoom = if active {
                    Some(clamp_overview_zoom(scale.value()))
                } else {
                    None
                };
            } else if !active {
                st.borrow_mut().zoom = None;
            }
            glib::Propagation::Proceed
        });
    }
    {
        let st = Rc::clone(&ov_state);
        let sw = zoom_default_sw.downgrade();
        zoom_scale.connect_value_changed(move |sc| {
            if sw.upgrade().is_some_and(|w| w.is_active()) {
                st.borrow_mut().zoom = Some(clamp_overview_zoom(sc.value()));
            }
        });
    }
    zoom_row.trailing.append(&zoom_scale);
    zoom_row.trailing.append(&zoom_default_sw);
    list.append(&zoom_row.root);

    // 2. Overview backdrop color (#rrggbb optional)
    let bg_row = build_list_row(
        None,
        tr(loc, "总览背景色", "Overview Backdrop Color"),
        Some(tr(
            loc,
            "留空表示沿用合成器默认值，或输入十六进制色值",
            "Leave blank for compositor default, or enter a #rrggbb hex color",
        )),
        false,
    );
    let bg_entry = gtk4::Entry::new();
    bg_entry.set_placeholder_text(Some("#1e1e2e"));
    bg_entry.set_width_chars(10);
    bg_entry.set_sensitive(!runtime.read_only_mode);
    if let Some(ref c) = ov_state.borrow().backdrop_color {
        bg_entry.set_text(c);
    }
    {
        let st = Rc::clone(&ov_state);
        bg_entry.connect_changed(move |e| {
            let txt = e.text().trim().to_string();
            st.borrow_mut().backdrop_color = (!txt.is_empty()).then_some(txt);
        });
    }
    bg_row.trailing.append(&bg_entry);
    list.append(&bg_row.root);

    // 3. Workspace shadow segmented selector (Default / On / Off)
    let shadow_row = build_list_row(
        None,
        tr(loc, "总览工作区阴影", "Overview Workspace Shadow"),
        None,
        false,
    );
    let init_shadow_idx = match ov_state.borrow().workspace_shadow_enabled {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    };
    let shadow_opts: [(usize, &str, Option<&str>); 3] = [
        (0, tr(loc, "默认", "Default"), None),
        (1, tr(loc, "开启", "On"), None),
        (2, tr(loc, "关闭", "Off"), None),
    ];
    let shadow_seg = build_segmented(&shadow_opts, init_shadow_idx, {
        let st = Rc::clone(&ov_state);
        move |idx| {
            st.borrow_mut().workspace_shadow_enabled = match idx {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            };
        }
    });
    shadow_seg.container.set_sensitive(!runtime.read_only_mode);
    shadow_row.trailing.append(&shadow_seg.container);
    list.append(&shadow_row.root);

    // 4. Hot Corners (4 independent toggles)
    let hc_row = build_list_row(
        None,
        tr(loc, "屏幕热角触发", "Hot Corners"),
        Some(tr(
            loc,
            "鼠标移入指定角落时自动触发总览视图",
            "Trigger workspace overview when moving pointer into selected corners",
        )),
        false,
    );
    let hc_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let add_hc = |label: &str, active: bool, setter: fn(&mut GesturesSettingsKdl, bool)| {
        let btn = gtk4::ToggleButton::with_label(label);
        btn.add_css_class("nd-pill-btn");
        btn.set_active(active);
        btn.set_sensitive(!runtime.read_only_mode);
        set_pointer(&btn);
        let s = Rc::clone(&gest_state);
        btn.connect_toggled(move |b| setter(&mut s.borrow_mut(), b.is_active()));
        hc_box.append(&btn);
    };
    let g_now = gest_state.borrow().clone();
    add_hc(tr(loc, "左上", "TL"), g_now.hot_corners_top_left, |g, v| g.hot_corners_top_left = v);
    add_hc(tr(loc, "右上", "TR"), g_now.hot_corners_top_right, |g, v| g.hot_corners_top_right = v);
    add_hc(tr(loc, "左下", "BL"), g_now.hot_corners_bottom_left, |g, v| g.hot_corners_bottom_left = v);
    add_hc(tr(loc, "右下", "BR"), g_now.hot_corners_bottom_right, |g, v| g.hot_corners_bottom_right = v);
    hc_row.trailing.append(&hc_box);
    list.append(&hc_row.root);

    body.append(&list);

    // Advanced disclosure: Drag-and-Drop edge scroll & workspace switch
    let dnd_list = build_list();

    let view_scroll_row = build_list_row(
        None,
        tr(loc, "拖拽窗口至左右边缘自动滚动", "DnD Edge View Scroll"),
        None,
        false,
    );
    let vs_sw = gtk4::Switch::builder()
        .active(g_now.dnd_edge_view_scroll_enabled)
        .sensitive(!runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&vs_sw);
    {
        let s = Rc::clone(&gest_state);
        vs_sw.connect_state_set(move |_, active| {
            s.borrow_mut().dnd_edge_view_scroll_enabled = active;
            glib::Propagation::Proceed
        });
    }
    let vs_width = gtk4::SpinButton::with_range(
        f64::from(DND_TRIGGER_MIN_PX),
        f64::from(DND_TRIGGER_MAX_PX),
        5.0,
    );
    let init_vs_width = clamp_dnd_trigger_px(
        f64::from(g_now.dnd_edge_view_scroll_trigger_width),
        DND_DEFAULT_VIEW_SCROLL_WIDTH_PX,
    );
    vs_width.set_value(f64::from(init_vs_width));
    vs_width.set_sensitive(!runtime.read_only_mode);
    vs_width.set_tooltip_text(Some(tr(loc, "触发宽度（像素）", "Trigger width (px)")));
    {
        let s = Rc::clone(&gest_state);
        vs_width.connect_value_changed(move |sp| {
            s.borrow_mut().dnd_edge_view_scroll_trigger_width =
                clamp_dnd_trigger_px(sp.value(), DND_DEFAULT_VIEW_SCROLL_WIDTH_PX);
        });
    }
    view_scroll_row.trailing.append(&vs_width);
    view_scroll_row.trailing.append(&vs_sw);
    dnd_list.append(&view_scroll_row.root);

    let ws_switch_row = build_list_row(
        None,
        tr(
            loc,
            "拖拽窗口至上下边缘切换工作区",
            "DnD Edge Workspace Switch",
        ),
        None,
        false,
    );
    let ws_sw = gtk4::Switch::builder()
        .active(g_now.dnd_edge_workspace_switch_enabled)
        .sensitive(!runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&ws_sw);
    {
        let s = Rc::clone(&gest_state);
        ws_sw.connect_state_set(move |_, active| {
            s.borrow_mut().dnd_edge_workspace_switch_enabled = active;
            glib::Propagation::Proceed
        });
    }
    let ws_height = gtk4::SpinButton::with_range(
        f64::from(DND_TRIGGER_MIN_PX),
        f64::from(DND_TRIGGER_MAX_PX),
        5.0,
    );
    let init_ws_height = clamp_dnd_trigger_px(
        f64::from(g_now.dnd_edge_workspace_switch_trigger_height),
        DND_DEFAULT_WORKSPACE_HEIGHT_PX,
    );
    ws_height.set_value(f64::from(init_ws_height));
    ws_height.set_sensitive(!runtime.read_only_mode);
    ws_height.set_tooltip_text(Some(tr(loc, "触发高度（像素）", "Trigger height (px)")));
    {
        let s = Rc::clone(&gest_state);
        ws_height.connect_value_changed(move |sp| {
            s.borrow_mut().dnd_edge_workspace_switch_trigger_height =
                clamp_dnd_trigger_px(sp.value(), DND_DEFAULT_WORKSPACE_HEIGHT_PX);
        });
    }
    ws_switch_row.trailing.append(&ws_height);
    ws_switch_row.trailing.append(&ws_sw);
    dnd_list.append(&ws_switch_row.root);

    let dnd_disc = build_disclosure(
        tr(loc, "高级拖拽边缘手势参数", "Advanced Drag Edge Gestures"),
        None,
        false,
        &dnd_list,
    );
    body.append(&dnd_disc);

    // Save handler: reload latest files first so sibling fields are never clobbered.
    // Downgrade badge and button handles to avoid a `save_btn` self-cycle and prevent
    // retaining destroyed widgets across async validation/reload.
    {
        let rt = runtime.clone();
        let ov_s = Rc::clone(&ov_state);
        let gest_s = Rc::clone(&gest_state);
        let badge = status_badge.downgrade();
        let _coord_ref = coord;
        save_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let next_ov = ov_s.borrow().clone();
            let next_gest = gest_s.borrow().clone();
            let root_cfg = rt.niri_root_config.clone();
            let niri_dir = root_cfg
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_path_buf();
            let desk_path = niri_dir.join("conf/desktop-settings.kdl");
            let in_path = niri_dir.join("conf/input.kdl");
            btn.set_sensitive(false);
            let badge_done = badge.clone();
            let btn_done = btn.downgrade();
            rt.spawn_on_main(
                async move {
                    let desk_load_path = desk_path.clone();
                    let in_load_path = in_path.clone();
                    let (orig_desk, desk, input) = tokio::task::spawn_blocking(move || {
                        let orig_desk = DesktopSettingsKdl::load_from(&desk_load_path)?;
                        let orig_input = InputSettingsKdl::load_from(&in_load_path)?;
                        let (desk, input) = prepare_overview_gestures_pair(
                            &orig_desk, &orig_input, next_ov, next_gest,
                        )?;
                        Ok::<_, SystemOpsError>((orig_desk, desk, input))
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))??;
                    desk.save_validated(&root_cfg, &desk_path).await?;
                    if let Err(err) = input.save_validated(&root_cfg, &in_path).await {
                        if let Err(rb_err) = orig_desk.save_validated(&root_cfg, &desk_path).await {
                            tracing::warn!(%rb_err, "failed to restore desktop-settings.kdl");
                        }
                        return Err(err);
                    }
                    if let Ok(client) = NiriClient::from_env() {
                        let _ = client
                            .action(NiriAction::LoadConfigFile { path: None })
                            .await;
                    }
                    Ok::<(), SystemOpsError>(())
                },
                move |res| {
                    if let Some(b_btn) = btn_done.upgrade() {
                        b_btn.set_sensitive(true);
                    }
                    let Some(badge_done) = badge_done.upgrade() else {
                        return;
                    };
                    badge_done.set_visible(true);
                    match res {
                        Ok(()) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "已校验并生效", "Validated & Applied"),
                            );
                        }
                        Err(e) => {
                            let safe = sanitize_error_text(&e.to_string(), 240);
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "保存失败", "Save Failed"),
                            );
                            badge_done.set_tooltip_text((!safe.is_empty()).then_some(safe.as_str()));
                        }
                    }
                },
            );
        });
    }

    card
}

#[cfg(test)]
mod tests;
