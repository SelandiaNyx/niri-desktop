//! Live miniature terminal preview sync and bidirectional widget↔prefs wiring for
//! `"appearance-terminal"`.
//!
//! - **What this file owns**: `build_refresh_live_preview`, `wire_widget_to_prefs_sync`,
//!   `build_push_prefs_to_widgets`, and pure helpers for clamping, segmented-control decoding, and
//!   preview label formatting.
//! - **Does NOT own**: Card layout scaffolding (`mod.rs`), background probing/Apply/Reset handlers
//!   (`actions.rs`), or preview widget construction (`../preview_and_helpers.rs`).
//! - **Safety boundaries**: Guards programmatic widget updates with `updating_ui` to prevent
//!   feedback loops; clamps every numeric input to `TerminalStudioPrefs` safe bounds.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    TerminalCursorBlink, TerminalCursorShape, TerminalDecorations, TerminalStudioPrefs,
};

use super::super::super::AppearanceSyncHooks;
use super::super::controls_grid::TerminalControlWidgets;
use super::super::preview_and_helpers::{
    TerminalPreviewWidgets, apply_terminal_font_attrs, cursor_glyph, format_opacity_badge,
    format_preview_meta_badge, format_terminal_preview_css, read_seg_idx,
};
use crate::runtime::StudioRuntime;

/// Snap raw slider opacity to `0.02` increments clamped within `[0.40, 1.00]`.
pub(super) fn snap_opacity(raw: f64) -> f32 {
    if !raw.is_finite() {
        return TerminalStudioPrefs::default().opacity;
    }
    ((raw * 50.0).round() / 50.0).clamp(0.40, 1.00) as f32
}

/// Clamp raw font-size spin input to `[8.0, 28.0]`, falling back to default on non-finite values.
pub(super) fn clamp_font_size(raw: f64) -> f32 {
    if !raw.is_finite() {
        return TerminalStudioPrefs::default().font_size_pt;
    }
    raw.clamp(8.0, 28.0) as f32
}

/// Decode segmented button index into [`TerminalCursorShape`].
pub(super) fn decode_cursor_shape(idx: usize) -> TerminalCursorShape {
    match idx {
        1 => TerminalCursorShape::Block,
        2 => TerminalCursorShape::Underline,
        _ => TerminalCursorShape::Beam,
    }
}

/// Decode segmented button index into [`TerminalCursorBlink`].
pub(super) fn decode_cursor_blink(idx: usize) -> TerminalCursorBlink {
    match idx {
        1 => TerminalCursorBlink::Off,
        2 => TerminalCursorBlink::Always,
        _ => TerminalCursorBlink::On,
    }
}

/// Decode segmented button index into [`TerminalDecorations`].
pub(super) fn decode_decorations(idx: usize) -> TerminalDecorations {
    if idx == 1 {
        TerminalDecorations::Full
    } else {
        TerminalDecorations::None
    }
}

/// Compute non-negative GTK box spacing for preview lines from `line_offset_y`.
pub(super) fn preview_line_spacing(line_offset_y: i8) -> i32 {
    (i32::from(line_offset_y) + 2).max(0)
}

/// Resolve localized badge label for preview decoration mode.
pub(super) fn preview_deco_label(loc: UiLocale, show_bar: bool) -> &'static str {
    if show_bar {
        tr(loc, "标题栏", "Decorated")
    } else {
        tr(loc, "无边框", "Borderless")
    }
}

/// Format the final sample output line of the miniature preview with the active cursor glyph.
pub(super) fn format_preview_last_line(shape: TerminalCursorShape) -> String {
    format!(
        "Finished dev [unoptimized] · 0 warnings  {}",
        cursor_glyph(shape)
    )
}

/// Wire live preview refresh, theme-change hook, widget→prefs sync, and return `push_prefs`.
pub(super) fn wire_card_sync(
    runtime: &StudioRuntime,
    hooks: &AppearanceSyncHooks,
    prefs_state: &Rc<RefCell<TerminalStudioPrefs>>,
    mono_font_items: &Rc<RefCell<Vec<String>>>,
    preview: &TerminalPreviewWidgets,
    ctrl: &TerminalControlWidgets,
    loc: UiLocale,
) -> Rc<dyn Fn(&TerminalStudioPrefs)> {
    let updating_ui = Rc::new(Cell::new(false));
    let refresh_live_preview = build_refresh_live_preview(runtime, prefs_state, preview, loc);
    {
        let preview_cb = Rc::clone(&refresh_live_preview);
        hooks.register_theme_updater(move |_| {
            preview_cb();
        });
    }
    wire_widget_to_prefs_sync(
        &updating_ui,
        prefs_state,
        mono_font_items,
        ctrl,
        &refresh_live_preview,
    );
    build_push_prefs_to_widgets(
        &updating_ui,
        prefs_state,
        mono_font_items,
        ctrl,
        &refresh_live_preview,
    )
}

/// Build the closure that refreshes preview CSS, margins, labels, fonts, and cursor glyph.
fn build_refresh_live_preview(
    runtime: &StudioRuntime,
    prefs_state: &Rc<RefCell<TerminalStudioPrefs>>,
    preview: &TerminalPreviewWidgets,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt_p = runtime.clone();
    let prefs_p = Rc::clone(prefs_state);
    let css_p = preview.css.clone();
    let pad_w = preview.pad_box.downgrade();
    let deco_w = preview.deco_badge.downgrade();
    let meta_w = preview.meta_badge.downgrade();
    let lines_w: Vec<glib::WeakRef<gtk4::Label>> =
        preview.lines.iter().map(|l| l.downgrade()).collect();

    Rc::new(move || {
        let (Some(pad_p), Some(deco_b), Some(meta_b)) =
            (pad_w.upgrade(), deco_w.upgrade(), meta_w.upgrade())
        else {
            return;
        };
        let prefs = prefs_p.borrow().clone();
        let show_bar = prefs.decorations == TerminalDecorations::Full;
        let theme = rt_p.theme_state.borrow().resolved.clone();
        css_p.load_from_string(&format_terminal_preview_css(
            &theme,
            prefs.opacity,
            show_bar,
        ));

        pad_p.set_margin_start(i32::from(prefs.padding_x));
        pad_p.set_margin_end(i32::from(prefs.padding_x));
        pad_p.set_margin_top(i32::from(prefs.padding_y));
        pad_p.set_margin_bottom(i32::from(prefs.padding_y));
        pad_p.set_spacing(preview_line_spacing(prefs.line_offset_y));

        deco_b.set_text(preview_deco_label(loc, show_bar));
        meta_b.set_text(&format_preview_meta_badge(&prefs));

        let mut last_lbl = None;
        for weak in &lines_w {
            if let Some(lbl) = weak.upgrade() {
                apply_terminal_font_attrs(&lbl, &prefs.font_family, prefs.font_size_pt);
                last_lbl = Some(lbl);
            }
        }
        if let Some(last) = last_lbl {
            last.set_text(&format_preview_last_line(prefs.cursor_shape));
        }
    })
}

/// Wire zero-latency preview & `prefs_state` mutations for every control widget.
fn wire_widget_to_prefs_sync(
    updating_ui: &Rc<Cell<bool>>,
    prefs_state: &Rc<RefCell<TerminalStudioPrefs>>,
    mono_font_items: &Rc<RefCell<Vec<String>>>,
    ctrl: &TerminalControlWidgets,
    refresh_live_preview: &Rc<dyn Fn()>,
) {
    let sync_prefs_from_widgets: Rc<dyn Fn()> = {
        let guard = Rc::clone(updating_ui);
        let prefs_ref = Rc::clone(prefs_state);
        let items_ref = Rc::clone(mono_font_items);
        let dd_w = ctrl.font_dd.downgrade();
        let sz_w = ctrl.font_size_spin.downgrade();
        let off_w = ctrl.line_offset_spin.downgrade();
        let op_w = ctrl.opacity_scale.downgrade();
        let op_ro = ctrl.opacity_ro.downgrade();
        let px_w = ctrl.pad_x_spin.downgrade();
        let py_w = ctrl.pad_y_spin.downgrade();
        let dp_w = ctrl.dyn_pad_sw.downgrade();
        let sh_box = ctrl.shape_seg.container.downgrade();
        let bl_box = ctrl.blink_seg.container.downgrade();
        let hl_w = ctrl.hollow_sw.downgrade();
        let sc_w = ctrl.scrollback_spin.downgrade();
        let cp_w = ctrl.copy_sel_sw.downgrade();
        let vb_w = ctrl.visual_bell_sw.downgrade();
        let dc_box = ctrl.deco_seg.container.downgrade();
        let ft_w = ctrl.follow_theme_sw.downgrade();
        let preview_cb = Rc::clone(refresh_live_preview);

        Rc::new(move || {
            if guard.get() {
                return;
            }
            let (
                Some(dd_w),
                Some(sz_w),
                Some(off_w),
                Some(op_w),
                Some(op_ro),
                Some(px_w),
                Some(py_w),
                Some(dp_w),
                Some(sh_box),
                Some(bl_box),
                Some(hl_w),
                Some(sc_w),
                Some(cp_w),
                Some(vb_w),
                Some(dc_box),
                Some(ft_w),
            ) = (
                dd_w.upgrade(),
                sz_w.upgrade(),
                off_w.upgrade(),
                op_w.upgrade(),
                op_ro.upgrade(),
                px_w.upgrade(),
                py_w.upgrade(),
                dp_w.upgrade(),
                sh_box.upgrade(),
                bl_box.upgrade(),
                hl_w.upgrade(),
                sc_w.upgrade(),
                cp_w.upgrade(),
                vb_w.upgrade(),
                dc_box.upgrade(),
                ft_w.upgrade(),
            )
            else {
                return;
            };
            let selected_font = items_ref
                .borrow()
                .get(dd_w.selected() as usize)
                .cloned()
                .unwrap_or_default();
            let op_val = snap_opacity(op_w.value());
            op_ro.set_text(&format_opacity_badge(op_val));

            let mut p = prefs_ref.borrow_mut();
            p.font_family = selected_font;
            p.font_size_pt = clamp_font_size(sz_w.value());
            p.line_offset_y = off_w.value_as_int().clamp(-4, 12) as i8;
            p.opacity = op_val;
            p.padding_x = px_w.value_as_int().clamp(0, 32) as u16;
            p.padding_y = py_w.value_as_int().clamp(0, 32) as u16;
            p.dynamic_padding = dp_w.is_active();
            p.cursor_shape = decode_cursor_shape(read_seg_idx(&sh_box));
            p.cursor_blinking = decode_cursor_blink(read_seg_idx(&bl_box));
            p.unfocused_hollow = hl_w.is_active();
            p.scrollback_lines = sc_w.value_as_int().clamp(500, 100_000) as u32;
            p.copy_on_select = cp_w.is_active();
            p.visual_bell_ms = if vb_w.is_active() { 120 } else { 0 };
            p.decorations = decode_decorations(read_seg_idx(&dc_box));
            p.follow_niridesk_theme = ft_w.is_active();
            drop(p);
            preview_cb();
        })
    };

    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.font_dd.connect_selected_notify(move |_| sync());
    }
    for spin in [
        &ctrl.font_size_spin,
        &ctrl.line_offset_spin,
        &ctrl.pad_x_spin,
        &ctrl.pad_y_spin,
        &ctrl.scrollback_spin,
    ] {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        spin.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.opacity_scale.connect_value_changed(move |_| sync());
    }
    for sw in [
        &ctrl.dyn_pad_sw,
        &ctrl.hollow_sw,
        &ctrl.copy_sel_sw,
        &ctrl.visual_bell_sw,
        &ctrl.follow_theme_sw,
    ] {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        sw.connect_active_notify(move |_| sync());
    }
    for container in [
        &ctrl.shape_seg.container,
        &ctrl.blink_seg.container,
        &ctrl.deco_seg.container,
    ] {
        let mut child = container.first_child();
        while let Some(w) = child {
            if let Some(tb) = w.downcast_ref::<gtk4::ToggleButton>() {
                let sync = Rc::clone(&sync_prefs_from_widgets);
                tb.connect_toggled(move |b| {
                    if b.is_active() {
                        sync();
                    }
                });
            }
            child = w.next_sibling();
        }
    }
}

/// Build closure to push [`TerminalStudioPrefs`] into UI widgets safely under `updating_ui`.
fn build_push_prefs_to_widgets(
    updating_ui: &Rc<Cell<bool>>,
    prefs_state: &Rc<RefCell<TerminalStudioPrefs>>,
    mono_font_items: &Rc<RefCell<Vec<String>>>,
    ctrl: &TerminalControlWidgets,
    refresh_live_preview: &Rc<dyn Fn()>,
) -> Rc<dyn Fn(&TerminalStudioPrefs)> {
    let guard = Rc::clone(updating_ui);
    let prefs_ref = Rc::clone(prefs_state);
    let items_ref = Rc::clone(mono_font_items);
    let dd_w = ctrl.font_dd.downgrade();
    let sz_w = ctrl.font_size_spin.downgrade();
    let off_w = ctrl.line_offset_spin.downgrade();
    let op_w = ctrl.opacity_scale.downgrade();
    let op_ro = ctrl.opacity_ro.downgrade();
    let px_w = ctrl.pad_x_spin.downgrade();
    let py_w = ctrl.pad_y_spin.downgrade();
    let dp_w = ctrl.dyn_pad_sw.downgrade();
    let sh_seg = ctrl.shape_seg.downgrade();
    let bl_seg = ctrl.blink_seg.downgrade();
    let hl_w = ctrl.hollow_sw.downgrade();
    let sc_w = ctrl.scrollback_spin.downgrade();
    let cp_w = ctrl.copy_sel_sw.downgrade();
    let vb_w = ctrl.visual_bell_sw.downgrade();
    let dc_seg = ctrl.deco_seg.downgrade();
    let ft_w = ctrl.follow_theme_sw.downgrade();
    let preview_cb = Rc::clone(refresh_live_preview);

    Rc::new(move |p: &TerminalStudioPrefs| {
        let (
            Some(dd_w),
            Some(sz_w),
            Some(off_w),
            Some(op_w),
            Some(op_ro),
            Some(px_w),
            Some(py_w),
            Some(dp_w),
            Some(hl_w),
            Some(sc_w),
            Some(cp_w),
            Some(vb_w),
            Some(ft_w),
        ) = (
            dd_w.upgrade(),
            sz_w.upgrade(),
            off_w.upgrade(),
            op_w.upgrade(),
            op_ro.upgrade(),
            px_w.upgrade(),
            py_w.upgrade(),
            dp_w.upgrade(),
            hl_w.upgrade(),
            sc_w.upgrade(),
            cp_w.upgrade(),
            vb_w.upgrade(),
            ft_w.upgrade(),
        )
        else {
            return;
        };
        guard.set(true);
        *prefs_ref.borrow_mut() = p.clone();
        if let Some(pos) = items_ref.borrow().iter().position(|f| f == &p.font_family) {
            dd_w.set_selected(pos as u32);
        }
        let safe_font_pt = clamp_font_size(f64::from(p.font_size_pt));
        let safe_opacity = snap_opacity(f64::from(p.opacity));
        sz_w.set_value(f64::from(safe_font_pt));
        off_w.set_value(f64::from(p.line_offset_y));
        op_w.set_value(f64::from(safe_opacity));
        op_ro.set_text(&format_opacity_badge(safe_opacity));
        px_w.set_value(f64::from(p.padding_x));
        py_w.set_value(f64::from(p.padding_y));
        dp_w.set_active(p.dynamic_padding);
        sh_seg.set_active(p.cursor_shape);
        bl_seg.set_active(p.cursor_blinking);
        hl_w.set_active(p.unfocused_hollow);
        sc_w.set_value(f64::from(p.scrollback_lines));
        cp_w.set_active(p.copy_on_select);
        vb_w.set_active(p.visual_bell_ms > 0);
        dc_seg.set_active(p.decorations);
        ft_w.set_active(p.follow_niridesk_theme);
        guard.set(false);
        preview_cb();
    })
}
