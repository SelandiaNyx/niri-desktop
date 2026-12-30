//! Single connected monitor override row widget (wallpaper pin dropdown, fit pills, quick reset).
//!
//! - **What this file owns**: `PersistOutputFn`, `RebuildFnSlot`, `OutputRowContext`, and
//!   `build_single_output_row`.
//! - **Explicitly does NOT own**: Section card shell, toolbar actions, or async persistence backend.
//! - **Safety boundary**: Hardware descriptions and wallpaper dropdown titles carry `.nd-user-content`
//!   so single-language copy auditing stays pure; `read_only_mode` never persists or dispatches IPC.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NiriOutput, WallpaperFitMode, WallpaperKind, WallpaperOutputOverride, WallpaperSelectionEntry,
};

use super::super::{WallpaperDomainShared, fit_mode_label};
use super::helpers::{DropdownChoice, format_output_hardware_summary};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_segmented, configure_ellipsize, safe_icon, set_badge_state,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) type PersistOutputFn = Rc<dyn Fn(String, Option<WallpaperSelectionEntry>, bool)>;
pub(super) type RebuildFnSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type WeakRebuildFnSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) struct OutputRowContext<'a> {
    pub rt: &'a StudioRuntime,
    pub sh: &'a WallpaperDomainShared,
    pub coord: &'a DomainCoordinator,
    pub loc: UiLocale,
    pub primary_name: Option<&'a str>,
    pub wp_outputs: &'a BTreeMap<String, WallpaperOutputOverride>,
    pub global_fit: WallpaperFitMode,
    pub cur_gal_sel: Option<&'a str>,
    pub catalog_choices: &'a [DropdownChoice],
    pub persist_fn: &'a PersistOutputFn,
    pub rebuild_slot: &'a WeakRebuildFnSlot,
}

pub(super) fn build_single_output_row(out: &NiriOutput, ctx: &OutputRowContext<'_>) -> gtk4::Box {
    let loc = ctx.loc;
    let is_prim = ctx.primary_name.is_some_and(|p| p == out.name);
    let ov: Option<&WallpaperOutputOverride> = ctx.wp_outputs.get(&out.name);
    let pinned_path = ov
        .and_then(|o| o.selection.as_ref())
        .map(|s| s.path.as_str())
        .filter(|s| !s.trim().is_empty());
    let fit_override = ov.and_then(WallpaperOutputOverride::parsed_fit_mode);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-row");
    card.set_hexpand(true);

    // Top header: Monitor connector, hardware resolution/scale, and assignment status
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = safe_icon(
        Some("video-display-symbolic"),
        "preferences-desktop-display-symbolic",
    );
    let hw_desc = format_output_hardware_summary(out);
    let hw_lbl = gtk4::Label::new(Some(&hw_desc));
    hw_lbl.add_css_class("nd-row-title");
    hw_lbl.add_css_class("nd-user-content");
    hw_lbl.set_halign(gtk4::Align::Start);
    hw_lbl.set_hexpand(true);
    configure_ellipsize(&hw_lbl, 46);
    hw_lbl.set_tooltip_text(Some(&hw_desc));

    hdr.append(&icon);
    hdr.append(&hw_lbl);

    if is_prim {
        let prim_badge = gtk4::Label::new(None);
        set_badge_state(&prim_badge, BadgeKind::Accent, tr(loc, "主屏幕", "Primary"));
        hdr.append(&prim_badge);
    }

    let assign_badge = gtk4::Label::new(None);
    let (akind, atxt) = if pinned_path.is_some() {
        (BadgeKind::Ok, tr(loc, "独立壁纸", "Pinned"))
    } else {
        (BadgeKind::Neutral, tr(loc, "跟随全局", "Following Global"))
    };
    set_badge_state(&assign_badge, akind, atxt);
    hdr.append(&assign_badge);

    let fit_badge = gtk4::Label::new(None);
    let effective_fit_txt = match fit_override {
        Some(m) => fit_mode_label(m, loc),
        None => fit_mode_label(ctx.global_fit, loc),
    };
    set_badge_state(
        &fit_badge,
        if fit_override.is_some() {
            BadgeKind::Accent
        } else {
            BadgeKind::Neutral
        },
        effective_fit_txt,
    );
    hdr.append(&fit_badge);
    card.append(&hdr);

    // Wallpaper assignment dropdown + quick buttons
    let assign_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let assign_lbl = gtk4::Label::new(Some(tr(loc, "分配壁纸", "Wallpaper")));
    assign_lbl.add_css_class("nd-caption");

    let labels: Vec<&str> = ctx
        .catalog_choices
        .iter()
        .map(|(_, lbl, _)| lbl.as_str())
        .collect();
    let str_list = gtk4::StringList::new(&labels);
    let dropdown = gtk4::DropDown::new(Some(str_list.clone()), gtk4::Expression::NONE);
    dropdown.set_widget_name("wp-display-selection");
    dropdown.add_css_class("nd-user-content");
    dropdown.set_hexpand(true);
    let active_idx = pinned_path
        .and_then(|pk| {
            ctx.catalog_choices
                .iter()
                .position(|(k, _, _)| k.as_deref() == Some(pk))
        })
        .unwrap_or_else(|| {
            if pinned_path.is_none() { return 0; }
            // The original source may be on a detached volume. A missing
            // pin must not appear to be the global default or be deleted
            // while GTK constructs the dropdown.
            str_list.append(tr(loc,"已固定的壁纸暂不可用","Pinned wallpaper unavailable"));
            labels.len()
        });
    dropdown.set_selected(active_idx as u32);
    set_pointer(&dropdown);

    let use_sel_btn = gtk4::Button::with_label(tr(loc, "设为画廊选中", "Use Selected"));
    use_sel_btn.add_css_class("nd-pill-btn");
    use_sel_btn.set_sensitive(ctx.cur_gal_sel.is_some());
    use_sel_btn.set_tooltip_text(Some(tr(
        loc,
        "将画廊当前选中的壁纸分配给此显示器",
        "Pin the currently selected gallery wallpaper to this display",
    )));
    set_pointer(&use_sel_btn);

    let reset_out_btn = gtk4::Button::with_label(tr(loc, "恢复全局", "Follow Global"));
    reset_out_btn.set_widget_name("wp-display-reset");
    reset_out_btn.add_css_class("nd-pill-btn");
    reset_out_btn.set_sensitive(ov.is_some_and(|rule| !rule.is_empty()));
    set_pointer(&reset_out_btn);

    assign_row.append(&assign_lbl);
    assign_row.append(&dropdown);
    assign_row.append(&use_sel_btn);
    assign_row.append(&reset_out_btn);
    card.append(&assign_row);

    // Per-display fit mode segmented bar
    let fit_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let fit_hdr = gtk4::Label::new(Some(tr(loc, "显示器适配", "Display Fit")));
    fit_hdr.add_css_class("nd-caption");
    fit_hdr.set_valign(gtk4::Align::Center);
    fit_row.append(&fit_hdr);

    let fit_opts: [(Option<WallpaperFitMode>, &str, Option<&str>); 6] = [
        (None, tr(loc, "跟随全局", "Global"), None),
        (
            Some(WallpaperFitMode::Auto),
            fit_mode_label(WallpaperFitMode::Auto, loc),
            None,
        ),
        (
            Some(WallpaperFitMode::Contain),
            fit_mode_label(WallpaperFitMode::Contain, loc),
            None,
        ),
        (
            Some(WallpaperFitMode::Cover),
            fit_mode_label(WallpaperFitMode::Cover, loc),
            None,
        ),
        (
            Some(WallpaperFitMode::Stretch),
            fit_mode_label(WallpaperFitMode::Stretch, loc),
            None,
        ),
        (
            Some(WallpaperFitMode::Center),
            fit_mode_label(WallpaperFitMode::Center, loc),
            None,
        ),
    ];
    let fit_seg = {
        let sh_f = ctx.sh.clone();
        let rt_f = ctx.rt.clone();
        let out_name_f = out.name.clone();
        let persist_f = Rc::clone(ctx.persist_fn);
        let fit_badge_w = fit_badge.downgrade();
        let reset_btn_w = reset_out_btn.downgrade();
        build_segmented(&fit_opts, fit_override, move |target_opt| {
            let (has_any_ov, g_fit) = {
                let mut g = sh_f.wp_state.borrow_mut();
                g.set_output_fit_mode(&out_name_f, target_opt);
                (
                    g.output_override(&out_name_f).is_some(),
                    g.display.fit_mode(),
                )
            };
            if let Some(reset_btn) = reset_btn_w.upgrade() {
                reset_btn.set_sensitive(has_any_ov);
            }
            let (bkind, btxt) = match target_opt {
                Some(m) => (BadgeKind::Accent, fit_mode_label(m, loc)),
                None => (BadgeKind::Neutral, fit_mode_label(g_fit, loc)),
            };
            if let Some(fit_badge) = fit_badge_w.upgrade() {
                set_badge_state(&fit_badge, bkind, btxt);
            }
            if !rt_f.read_only_mode {
                persist_f(out_name_f.clone(), None, false);
            }
        })
    };
    fit_row.append(&fit_seg.container);
    card.append(&fit_row);

    // Wire Dropdown change (`set_selected` already ran before connecting this signal)
    {
        let sh_dd = ctx.sh.clone();
        let rt_dd = ctx.rt.clone();
        let coord_dd = ctx.coord.clone();
        let out_name_dd = out.name.clone();
        let choices_dd = ctx.catalog_choices.to_vec();
        let persist_dd = Rc::clone(ctx.persist_fn);
        let slot_dd = ctx.rebuild_slot.clone();
        dropdown.connect_selected_notify(move |dd| {
            let sel_idx = dd.selected() as usize;
            let Some((key_opt, _, entry_opt)) = choices_dd.get(sel_idx) else {
                return;
            };
            sh_dd
                .wp_state
                .borrow_mut()
                .set_output_wallpaper(&out_name_dd, entry_opt.clone());
            if rt_dd.read_only_mode {
                coord_dd.toast(tr(
                    loc,
                    "预览模式：已验证显示器独立壁纸分配。",
                    "Preview mode: display wallpaper assignment verified.",
                ));
            } else {
                persist_dd(out_name_dd.clone(), entry_opt.clone(), key_opt.is_none());
                coord_dd.toast(if key_opt.is_some() {
                    tr(loc, "已选择独立壁纸，等待应用。", "Wallpaper selected. Apply when ready.")
                } else {
                    tr(
                        loc,
                        "已选择跟随全局，等待应用。",
                        "Global wallpaper selected. Apply when ready.",
                    )
                });
            }
            if let Some(slot) = slot_dd.upgrade()
                && let Some(ref f) = *slot.borrow()
            {
                f();
            }
        });
    }

    // Wire `Use Selected` quick button
    {
        let sh_s = ctx.sh.clone();
        let rt_s = ctx.rt.clone();
        let coord_s = ctx.coord.clone();
        let out_name_s = out.name.clone();
        let persist_s = Rc::clone(ctx.persist_fn);
        let slot_s = ctx.rebuild_slot.clone();
        use_sel_btn.connect_clicked(move |_| {
            let Some(key) = sh_s.selected_key.borrow().clone() else {
                return;
            };
            let item_opt = sh_s
                .library_items
                .borrow()
                .iter()
                .find(|i| i.canonical_key == key || i.media_path.to_string_lossy() == key)
                .cloned();
            let Some(item) = item_opt.filter(|item| matches!(item.kind, WallpaperKind::Image | WallpaperKind::Video)) else {
                coord_s.toast(tr(loc,"请选择图片或视频。","Select an image or video."));
                return;
            };
            let entry = niridesk_sys::wallpaper_engine::selection_entry_for_item(&item);
            sh_s.wp_state
                .borrow_mut()
                .set_output_wallpaper(&out_name_s, Some(entry.clone()));
            if rt_s.read_only_mode {
                coord_s.toast(tr(
                    loc,
                    "预览模式：已验证分配画廊选中壁纸。",
                    "Preview mode: gallery wallpaper assignment verified.",
                ));
            } else {
                persist_s(out_name_s.clone(), Some(entry), false);
                coord_s.toast(tr(
                    loc,
                    "已选择画廊壁纸，等待应用。",
                    "Gallery wallpaper selected. Apply when ready.",
                ));
            }
            if let Some(slot) = slot_s.upgrade()
                && let Some(ref f) = *slot.borrow()
            {
                f();
            }
        });
    }

    // Wire `Reset to Global` button
    {
        let sh_r = ctx.sh.clone();
        let rt_r = ctx.rt.clone();
        let coord_r = ctx.coord.clone();
        let out_name_r = out.name.clone();
        let persist_r = Rc::clone(ctx.persist_fn);
        let slot_r = ctx.rebuild_slot.clone();
        reset_out_btn.connect_clicked(move |_| {
            sh_r.wp_state
                .borrow_mut()
                .clear_output_override(&out_name_r);
            if !rt_r.read_only_mode {
                persist_r(out_name_r.clone(), None, true);
            }
            coord_r.toast(tr(
                loc,
                "已选择全局壁纸与适配，等待应用。",
                "Global wallpaper and fit selected. Apply when ready.",
            ));
            if let Some(slot) = slot_r.upgrade()
                && let Some(ref f) = *slot.borrow()
            {
                f();
            }
        });
    }

    card
}
