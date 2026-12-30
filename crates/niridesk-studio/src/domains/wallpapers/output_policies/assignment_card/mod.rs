//! Per-display wallpaper & fit assignment card (`"wallpapers-output-assign"`).
//!
//! Decomposed into cohesive submodules:
//! - `copy_and_sanitize`: Bidi/control-safe display sanitization, output/path validation
//!   and single-language toast error formatters.
//! - `weak_widgets`: [`glib::WeakRef`] widget bundle preventing GTK reference cycles across rebuilds
//!   and button/hook closures.
//! - `persist`: validate connector identities and mark the shared draft.
//! - `actions`: `Sync All Displays`, `Independent Shuffle`, and live Niri `Refresh Displays`.
//! - `tests`: pure offline unit tests for sanitization, copy purity, and backend validation.
//!
//! - **What this module owns**: [`build_output_assignment_card`] and the card's lifecycle wiring.
//! - **Explicitly does NOT own**: Single-row widget assembly (`output_row.rs`) or smart pause/mute
//!   policies (`smart_policies_card.rs`).
//! - **Fault-isolation boundary**: Headless / single-monitor environments display calm guidance
//!   banners; `read_only_mode` skips disk writes, Niri queries, and IPC dispatches cleanly.

mod actions;
mod copy_and_sanitize;
mod persist;
mod weak_widgets;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NiriOutput;

use super::super::WallpaperDomainShared;
use super::helpers::{
    build_dropdown_wallpaper_choices, format_outputs_count_badge, format_topology_notice,
    multi_monitor_shuffle_tooltip, multi_monitor_sync_tooltip, sort_outputs_primary_first,
};
use super::output_row::{OutputRowContext, RebuildFnSlot, build_single_output_row};
use self::actions::{
    ActionWiringContext, wire_independent_shuffle_button, wire_refresh_displays_button,
    wire_sync_all_button,
};
use self::copy_and_sanitize::{
    is_safe_output_name, sanitize_assignment_display_text,
};
use self::persist::build_persist_outputs_fn;
use self::weak_widgets::{WeakAssignmentWidgets, invoke_rebuild};
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, make_pill_button,
    set_badge_state,
};
use crate::runtime::StudioRuntime;
use crate::domains::wallpapers::WallpaperSeed;

/// Maximum visible scalar values for per-display wallpaper dropdown labels.
const DROPDOWN_TITLE_MAX_CHARS: usize = 160;

pub(in crate::domains::wallpapers) fn build_output_assignment_card(
    runtime: &StudioRuntime,
    initial: &WallpaperSeed,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (out_card, out_actions, out_body) = build_section_card(
        tr(
            loc,
            "多屏壁纸与适配分配",
            "Per-Display Wallpaper & Fit Assignment",
        ),
        Some(tr(
            loc,
            "动态探测当前已连接的 Niri 显示器，支持为每台显示器独立指定壁纸或缩放适配模式。",
            "Dynamically discovers connected Niri monitors so each display can override its wallpaper or fit mode.",
        )),
    );

    let count_badge = gtk4::Label::new(None);
    out_actions.append(&count_badge);

    let sync_all_btn = make_pill_button(tr(loc, "同步到全部屏幕", "Sync All Displays"), false);
    out_actions.append(&sync_all_btn);

    let indep_shuffle_btn =
        make_pill_button(tr(loc, "多屏独立随机", "Independent Shuffle"), false);
    out_actions.append(&indep_shuffle_btn);

    let refresh_btn = make_pill_button(tr(loc, "刷新显示器", "Refresh Displays"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新从 Niri 合成器读取已连接的显示器拓扑",
        "Reload connected monitors from the Niri compositor",
    )));
    out_actions.append(&refresh_btn);

    let banner_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    banner_box.add_css_class("nd-inset");
    let banner_lbl = gtk4::Label::new(None);
    banner_lbl.add_css_class("nd-caption");
    banner_lbl.set_halign(gtk4::Align::Start);
    banner_lbl.set_wrap(true);
    banner_lbl.set_xalign(0.0);
    banner_lbl.set_hexpand(true);
    banner_box.append(&banner_lbl);
    out_body.append(&banner_box);

    let outputs_list_box = build_list();
    out_body.append(&outputs_list_box);

    let safe_initial_outputs = persist::checked_outputs(initial.niri_outputs.clone()).unwrap_or_default();
    let safe_primary = initial
        .primary_output_name
        .clone()
        .filter(|name| is_safe_output_name(name));
    let live_outputs: Rc<RefCell<Vec<NiriOutput>>> = Rc::new(RefCell::new(
        sort_outputs_primary_first(&safe_initial_outputs, safe_primary.as_deref()),
    ));
    let primary_name: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(safe_primary));

    let persist_outputs = build_persist_outputs_fn(shared, coord, loc);

    let rebuild_slot: RebuildFnSlot = Rc::new(RefCell::new(None));
    let weak_slot = Rc::downgrade(&rebuild_slot);
    let weak_widgets = WeakAssignmentWidgets::new(
        &count_badge,
        &banner_box,
        &banner_lbl,
        &outputs_list_box,
        &sync_all_btn,
        &indep_shuffle_btn,
    );

    let rebuild_outputs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_c = coord.clone();
        let outs_ref = Rc::clone(&live_outputs);
        let prim_ref = Rc::clone(&primary_name);
        let persist_fn = Rc::clone(&persist_outputs);
        let slot_ref = weak_slot.clone();

        Rc::new(move || {
            let Some(w) = weak_widgets.upgrade() else {
                return;
            };
            clear_box_children(&w.outputs_list_box);

            let outs = outs_ref.borrow().clone();
            let prim = prim_ref.borrow().clone();
            let (lib_items, wp_outputs, global_sel, global_fit, cur_gal_sel) = {
                let items = sh.library_items.borrow().clone();
                let g = sh.wp_state.borrow();
                let gal_sel = sh.selected_key.borrow().clone();
                (
                    items,
                    g.outputs.clone(),
                    g.selection.clone(),
                    g.display.fit_mode(),
                    gal_sel,
                )
            };

            // Keep the exact set shown in the editor. Applying can only
            // target this topology, regardless of a later focus change.
            sh.observe_outputs(&outs);
            let has_multi_displays = outs.len() >= 2;
            w.sync_all_btn.set_sensitive(has_multi_displays);
            w.sync_all_btn
                .set_tooltip_text(Some(multi_monitor_sync_tooltip(outs.len(), loc)));
            w.indep_shuffle_btn
                .set_sensitive(has_multi_displays && !lib_items.is_empty());
            w.indep_shuffle_btn
                .set_tooltip_text(Some(multi_monitor_shuffle_tooltip(
                    outs.len(),
                    lib_items.len(),
                    loc,
                )));

            let (badge_kind, badge_txt) = format_outputs_count_badge(outs.len(), loc);
            set_badge_state(&w.count_badge, badge_kind, &badge_txt);

            let (show_banner, banner_txt) = format_topology_notice(outs.len(), loc);
            w.banner_box.set_visible(show_banner);
            if show_banner {
                w.banner_lbl.set_text(banner_txt);
            }

            append_offline(&w.outputs_list_box, &outs, &sh, &slot_ref, loc);
            if outs.is_empty() { return; }

            let eligible: Vec<_> = lib_items.into_iter().filter(|item|
                matches!(item.kind, niridesk_sys::WallpaperKind::Image | niridesk_sys::WallpaperKind::Video)
            ).collect();
            let mut catalog_choices = build_dropdown_wallpaper_choices(
                &eligible,
                &wp_outputs,
                global_sel.as_ref(),
                cur_gal_sel.as_deref(),
                loc,
            );
            for (key, lbl, _) in &mut catalog_choices {
                if key.is_some() {
                    let safe = sanitize_assignment_display_text(lbl, DROPDOWN_TITLE_MAX_CHARS);
                    *lbl = if safe.is_empty() {
                        tr(loc, "未命名壁纸", "Untitled Wallpaper").to_string()
                    } else {
                        safe
                    };
                }
            }

            let row_ctx = OutputRowContext {
                rt: &rt,
                sh: &sh,
                coord: &coord_c,
                loc,
                primary_name: prim.as_deref(),
                wp_outputs: &wp_outputs,
                global_fit,
                cur_gal_sel: cur_gal_sel.as_deref(),
                catalog_choices: &catalog_choices,
                persist_fn: &persist_fn,
                rebuild_slot: &slot_ref,
            };

            for out in &outs {
                let card = build_single_output_row(out, &row_ctx);
                w.outputs_list_box.append(&card);
            }
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_outputs));
    {
        let slot_clear = Rc::clone(&rebuild_slot);
        outputs_list_box.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    rebuild_outputs();

    // Refresh outputs list when gallery rescans, selection changes, or debounced fit settles.
    // All hooks capture only weak rebuild slots so destroyed cards never stay pinned in `shared`.
    {
        let slot = weak_slot.clone();
        shared.set_outputs_refresh_hook(Rc::new(move || invoke_rebuild(&slot)));
    }
    {
        let slot = weak_slot.clone();
        shared.on_selection_changed(Rc::new(move || invoke_rebuild(&slot)));
    }
    {
        let slot = weak_slot.clone();
        shared.on_display_fit_changed(Rc::new(move || invoke_rebuild(&slot)));
    }

    let action_ctx = ActionWiringContext {
        runtime,
        shared,
        coord,
        live_outputs: &live_outputs,
        primary_name: &primary_name,
        rebuild_slot: &weak_slot,
        loc,
    };
    wire_sync_all_button(&sync_all_btn, &action_ctx);
    wire_independent_shuffle_button(&indep_shuffle_btn, &action_ctx);
    wire_refresh_displays_button(&refresh_btn, &action_ctx);

    out_card
}

/// Offline pins still suppress global rotation. Keep them visible and
/// removable without naming a replacement connector or requiring hotplug.
fn append_offline(
    list: &gtk4::Box,
    outputs: &[NiriOutput],
    shared: &WallpaperDomainShared,
    slot: &super::output_row::WeakRebuildFnSlot,
    loc: UiLocale,
) {
    let state = shared.wp_state.borrow();
    let pins: Vec<_> = state.outputs.iter().filter(|(name, rule)|
        !rule.is_empty() && !outputs.iter().any(|out| &out.name == *name))
        .map(|(name,_)| name.clone()).collect();
    drop(state);
    for name in pins {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let safe = sanitize_assignment_display_text(&name, 96);
        let label = gtk4::Label::new(Some(&safe));
        label.add_css_class("nd-user-content");
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        row.set_widget_name("wp-offline-display");
        row.append(&label);
        row.append(&gtk4::Label::new(Some(tr(loc,"未连接","Offline"))));
        let reset = make_pill_button(tr(loc, "恢复全局","Follow Global"),false);
        let sh = shared.clone();
        let slot = slot.clone();
        reset.connect_clicked(move |_| {
            if sh.current_editor() && sh.wp_state.borrow_mut().clear_output_override(&name) {
                sh.changed(super::super::Change::Layout);
                invoke_rebuild(&slot);
            }
        });
        row.append(&reset);
        list.append(&row);
    }
}
