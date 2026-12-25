//! GTK4 control builders and reactive bindings for the ENE MS-ARGB subsection.
//!
//! What this file owns:
//! - Building the color source/swatch row, lighting mode selector, brightness slider/readout row,
//!   and action row (feedback label, Sync Theme Accent button, Apply Lighting button).
//! - Wiring reactive `on_theme_changed` and slider `connect_value_changed` handlers using
//!   `glib::WeakRef` so destroyed widgets are never retained.
//!
//! What this file does NOT own:
//! - Async hardware writes or button click handlers (`actions.rs`).
//! - Pure sanitization, math guards, or copy formatting (`copy_and_math.rs`).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, RgbColor, RgbMode};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    ArgbColorSource, format_rgb_mode_label,
};
use crate::domains::{
    DomainCoordinator, SegmentedControl, build_list_row, build_segmented, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::EneSharedState;
use super::copy_and_math::{
    DEFAULT_ENE_BRIGHTNESS, brightness_scale_opacity, clamp_brightness_pct, color_for_source,
    ene_action_tooltips, is_ene_writable, rgb_channel_unit, swatch_border_extent,
    swatch_inner_extent, theme_color_for_source,
};

/// Live widget and control handles produced by [`build_ene_controls`] for reactive and action wiring.
pub(super) struct EneBuiltControls {
    pub(super) swatch: gtk4::DrawingArea,
    pub(super) hex_lbl: gtk4::Label,
    pub(super) src_seg: SegmentedControl<ArgbColorSource>,
    pub(super) mode_seg: SegmentedControl<RgbMode>,
    pub(super) bright_scale: gtk4::Scale,
    pub(super) bright_ro: gtk4::Label,
    pub(super) feedback: gtk4::Label,
    pub(super) sync_theme_btn: gtk4::Button,
    pub(super) apply_ene_btn: gtk4::Button,
}

/// Build all ENE MS-ARGB rows and append them into `ene_list`.
pub(super) fn build_ene_controls(
    runtime: &StudioRuntime,
    ene_list: &gtk4::Box,
    state: &EneSharedState,
    init_accent: RgbColor,
    ene_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) -> EneBuiltControls {
    let (swatch, hex_lbl, src_seg) = build_color_source_row(runtime, ene_list, state, init_accent, loc);
    let (bright_scale, bright_ro) = build_brightness_widgets(loc);
    let mode_seg = build_mode_row(ene_list, state, &bright_scale, loc);
    append_brightness_row(ene_list, &bright_scale, &bright_ro, loc);
    let (feedback, sync_theme_btn, apply_ene_btn) =
        build_action_row(runtime, ene_list, ene_access, loc);

    EneBuiltControls {
        swatch,
        hex_lbl,
        src_seg,
        mode_seg,
        bright_scale,
        bright_ro,
        feedback,
        sync_theme_btn,
        apply_ene_btn,
    }
}

fn build_color_source_row(
    runtime: &StudioRuntime,
    ene_list: &gtk4::Box,
    state: &EneSharedState,
    init_accent: RgbColor,
    loc: UiLocale,
) -> (
    gtk4::DrawingArea,
    gtk4::Label,
    SegmentedControl<ArgbColorSource>,
) {
    let ene_color_row = build_list_row(
        Some("preferences-color-symbolic"),
        tr(loc, "灯光颜色来源", "Lighting Color Source"),
        None,
        false,
    );

    let argb_swatch = gtk4::DrawingArea::builder()
        .content_width(20)
        .content_height(20)
        .valign(gtk4::Align::Center)
        .build();
    {
        let c_ref = Rc::clone(&state.color);
        argb_swatch.set_draw_func(move |_, cr, w, h| {
            let c = c_ref.get();
            cr.set_source_rgb(
                rgb_channel_unit(c.r),
                rgb_channel_unit(c.g),
                rgb_channel_unit(c.b),
            );
            cr.rectangle(1.0, 1.0, swatch_inner_extent(w), swatch_inner_extent(h));
            let _ = cr.fill();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.28);
            cr.set_line_width(1.0);
            cr.rectangle(0.5, 0.5, swatch_border_extent(w), swatch_border_extent(h));
            let _ = cr.stroke();
        });
    }

    let argb_hex_lbl = gtk4::Label::new(Some(&init_accent.to_hex()));
    argb_hex_lbl.add_css_class("nd-badge");
    argb_hex_lbl.add_css_class("nd-tabular");

    let src_opts: [(ArgbColorSource, &str, Option<&str>); 3] = [
        (
            ArgbColorSource::ThemeAccent,
            tr(loc, "主题强调色", "Theme Accent"),
            None,
        ),
        (
            ArgbColorSource::ThemeSecondary,
            tr(loc, "主题辅助色", "Secondary"),
            None,
        ),
        (
            ArgbColorSource::WarmWhite,
            tr(loc, "纯净暖白", "Warm White"),
            None,
        ),
    ];
    let src_seg = {
        let src_state = Rc::clone(&state.color_src);
        let c_state = Rc::clone(&state.color);
        let swatch_w = argb_swatch.downgrade();
        let hex_lbl_w = argb_hex_lbl.downgrade();
        let rt_c = runtime.clone();
        build_segmented(&src_opts, ArgbColorSource::ThemeAccent, move |target_src| {
            src_state.set(target_src);
            let roles = &rt_c.theme_state.borrow().resolved.roles;
            let next_color = color_for_source(
                target_src,
                RgbColor::from(roles.accent),
                RgbColor::from(roles.secondary),
            );
            c_state.set(next_color);
            if let Some(lbl) = hex_lbl_w.upgrade() {
                lbl.set_text(&next_color.to_hex());
            }
            if let Some(sw) = swatch_w.upgrade() {
                sw.queue_draw();
            }
        })
    };

    ene_color_row.trailing.append(&argb_swatch);
    ene_color_row.trailing.append(&argb_hex_lbl);
    ene_color_row.trailing.append(&src_seg.container);
    ene_list.append(&ene_color_row.root);

    (argb_swatch, argb_hex_lbl, src_seg)
}

fn build_brightness_widgets(loc: UiLocale) -> (gtk4::Scale, gtk4::Label) {
    let init_br = f64::from(DEFAULT_ENE_BRIGHTNESS);
    let ene_bright_adj = gtk4::Adjustment::new(init_br, 0.0, 100.0, 1.0, 10.0, 0.0);
    let ene_bright_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&ene_bright_adj));
    ene_bright_scale.add_css_class("nd-tactile-slider");
    ene_bright_scale.set_draw_value(false);
    ene_bright_scale.set_hexpand(true);
    ene_bright_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "主板 ARGB 灯光亮度",
        "Motherboard ARGB Brightness",
    ))]);
    ene_bright_scale.set_tooltip_text(Some(tr(
        loc,
        "调节主板 ARGB 灯光输出亮度 (0%–100%)",
        "Adjust motherboard ARGB LED brightness (0%–100%)",
    )));
    set_pointer(&ene_bright_scale);

    let ene_bright_ro = gtk4::Label::new(Some(&format!("{DEFAULT_ENE_BRIGHTNESS}%")));
    ene_bright_ro.add_css_class("nd-metric-sm");
    ene_bright_ro.add_css_class("nd-tabular");
    ene_bright_ro.set_width_chars(5);
    ene_bright_ro.set_xalign(1.0);

    (ene_bright_scale, ene_bright_ro)
}

fn build_mode_row(
    ene_list: &gtk4::Box,
    state: &EneSharedState,
    bright_scale: &gtk4::Scale,
    loc: UiLocale,
) -> SegmentedControl<RgbMode> {
    let ene_mode_row = build_list_row(None, tr(loc, "灯效模式", "Lighting Mode"), None, false);
    let mode_opts: [(RgbMode, &str, Option<&str>); 3] = [
        (
            RgbMode::Static,
            format_rgb_mode_label(RgbMode::Static, loc),
            None,
        ),
        (
            RgbMode::Breath,
            format_rgb_mode_label(RgbMode::Breath, loc),
            None,
        ),
        (RgbMode::Off, format_rgb_mode_label(RgbMode::Off, loc), None),
    ];
    let mode_seg = {
        let m_state = Rc::clone(&state.mode);
        let br_scale_w = bright_scale.downgrade();
        build_segmented(&mode_opts, RgbMode::Static, move |target_mode| {
            m_state.set(target_mode);
            if let Some(sc) = br_scale_w.upgrade() {
                sc.set_opacity(brightness_scale_opacity(target_mode));
            }
        })
    };
    ene_mode_row.trailing.append(&mode_seg.container);
    ene_list.append(&ene_mode_row.root);
    mode_seg
}

fn append_brightness_row(
    ene_list: &gtk4::Box,
    bright_scale: &gtk4::Scale,
    bright_ro: &gtk4::Label,
    loc: UiLocale,
) {
    let ene_bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    ene_bright_row.add_css_class("nd-row");
    let ene_bright_lbl = gtk4::Label::new(Some(tr(loc, "灯光亮度", "Brightness")));
    ene_bright_lbl.add_css_class("nd-row-title");
    ene_bright_lbl.set_width_chars(11);
    ene_bright_lbl.set_xalign(0.0);

    ene_bright_row.append(&ene_bright_lbl);
    ene_bright_row.append(bright_scale);
    ene_bright_row.append(bright_ro);
    ene_list.append(&ene_bright_row);
}

fn build_action_row(
    runtime: &StudioRuntime,
    ene_list: &gtk4::Box,
    ene_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) -> (gtk4::Label, gtk4::Button, gtk4::Button) {
    let ene_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    ene_act_row.add_css_class("nd-row");
    let ene_feedback = gtk4::Label::new(Some(tr(
        loc,
        "仅在点击同步或应用时向硬件发送灯效指令，页面加载保持完全只读。",
        "Read-only on load; packets are sent only when you click Sync or Apply.",
    )));
    ene_feedback.add_css_class("nd-caption");
    ene_feedback.set_halign(gtk4::Align::Start);
    ene_feedback.set_hexpand(true);
    ene_feedback.set_wrap(true);
    ene_feedback.set_xalign(0.0);

    let sync_theme_btn = gtk4::Button::with_label(tr(
        loc,
        "同步当前 NiriDesk 主题强调色",
        "Sync NiriDesk Theme Accent",
    ));
    sync_theme_btn.add_css_class("nd-pill-btn");
    set_pointer(&sync_theme_btn);

    let apply_ene_btn = gtk4::Button::with_label(tr(loc, "应用灯效", "Apply Lighting"));
    apply_ene_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_ene_btn);

    let access = ene_access.get();
    let ene_writable = is_ene_writable(runtime.read_only_mode, access);
    sync_theme_btn.set_sensitive(ene_writable);
    apply_ene_btn.set_sensitive(ene_writable);
    let (sync_tip, apply_tip) = ene_action_tooltips(runtime.read_only_mode, access, loc);
    sync_theme_btn.set_tooltip_text(Some(sync_tip));
    apply_ene_btn.set_tooltip_text(Some(apply_tip));

    ene_act_row.append(&ene_feedback);
    ene_act_row.append(&sync_theme_btn);
    ene_act_row.append(&apply_ene_btn);
    ene_list.append(&ene_act_row);

    (ene_feedback, sync_theme_btn, apply_ene_btn)
}

/// Bind live theme updates and finite-guarded brightness slider readouts using `glib::WeakRef`.
pub(super) fn wire_ene_reactive_bindings(
    coord: &DomainCoordinator,
    state: &EneSharedState,
    built: &EneBuiltControls,
) {
    {
        let src_state = Rc::clone(&state.color_src);
        let c_state = Rc::clone(&state.color);
        let swatch_weak = built.swatch.downgrade();
        let hex_weak = built.hex_lbl.downgrade();
        coord.on_theme_changed(move |new_cfg| {
            let roles = &new_cfg.resolved.roles;
            if let Some(col) = theme_color_for_source(
                src_state.get(),
                RgbColor::from(roles.accent),
                RgbColor::from(roles.secondary),
            ) {
                c_state.set(col);
                if let Some(lbl) = hex_weak.upgrade() {
                    lbl.set_text(&col.to_hex());
                }
                if let Some(sw) = swatch_weak.upgrade() {
                    sw.queue_draw();
                }
            }
        });
    }
    {
        let br_state = Rc::clone(&state.brightness);
        let ro_w = built.bright_ro.downgrade();
        built.bright_scale.connect_value_changed(move |sc| {
            let pct = clamp_brightness_pct(sc.value(), br_state.get());
            br_state.set(pct);
            if let Some(ro) = ro_w.upgrade() {
                ro.set_text(&format!("{pct}%"));
            }
        });
    }
}
