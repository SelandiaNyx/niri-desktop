//! Card `"appearance-archetypes"`: 3 Cairo-rendered Structural Geometry Archetype cards
//! (`ArchitecturalCrisp`, `SoftTactile`, `TechnicalChamfer`) with live radius readout.
//!
//! - **Owns**: [`format_geometry_badge`] and [`build_archetypes_card`].
//! - **Does NOT own**: Preset color grid (`presets_card.rs`) or Cairo primitive drawing
//!   (`cairo_draw.rs`).
//! - **Synchronization**: Routes mutations through [`AppearanceSyncHooks`] to keep all sub-tabs
//!   and the top hero badge aligned.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{CornerProfile, ResolvedTheme, tr};
use niridesk_ipc::UiLocale;

use super::super::AppearanceSyncHooks;
use super::cairo_draw::draw_archetype_diagram;
use crate::domains::{DomainCoordinator, build_section_card, configure_ellipsize, set_pointer};
use crate::runtime::StudioRuntime;
use crate::style::archetype_labels;

pub(in crate::domains::appearance) fn format_geometry_badge(
    resolved: &ResolvedTheme,
    locale: UiLocale,
) -> String {
    let g = &resolved.geometry;
    match locale {
        UiLocale::ZhCn => format!(
            "侧栏 {}px · 窗口 {}px · 卡片 {}px",
            g.rail_width_px, g.window_radius_px, g.card_radius_px
        ),
        UiLocale::EnUs => format!(
            "Rail {}px · Window {}px · Card {}px",
            g.rail_width_px, g.window_radius_px, g.card_radius_px
        ),
    }
}

/// Build Card `"appearance-archetypes"` with 3 custom Cairo structural geometry cards.
pub(in crate::domains::appearance) fn build_archetypes_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();

    let (arch_card, arch_actions, arch_body) = build_section_card(
        tr(loc, "桌面几何风格", "Structural Geometry"),
        Some(tr(
            loc,
            "选择侧栏形态、窗口圆角曲率与卡片布局密度，全局界面立即生效。",
            "Select rail geometry, window corner curvature, and card spacing across the desktop.",
        )),
    );

    let arch_readout = gtk4::Label::new(Some(&format_geometry_badge(&init_cfg.resolved, loc)));
    arch_readout.add_css_class("nd-badge");
    arch_readout.add_css_class("nd-tabular");
    arch_actions.append(&arch_readout);

    let arch_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    type ArchButtonItem = (CornerProfile, gtk4::Button, gtk4::DrawingArea);
    let arch_buttons: Rc<RefCell<Vec<ArchButtonItem>>> = Rc::new(RefCell::new(Vec::new()));

    for (idx, profile) in CornerProfile::ALL.into_iter().enumerate() {
        let (title_txt, desc_txt, badge_txt) = archetype_labels(profile, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-archetype-card");
        if init_cfg.resolved.corner_profile == profile {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        inner.set_hexpand(true);

        let diagram = gtk4::DrawingArea::builder()
            .content_width(180)
            .content_height(64)
            .hexpand(true)
            .build();
        let rt_for_draw = runtime.clone();
        diagram.set_draw_func(move |_area, cr, width, height| {
            let cfg = rt_for_draw.theme_state.borrow();
            draw_archetype_diagram(
                cr,
                f64::from(width),
                f64::from(height),
                profile,
                &cfg.resolved.roles.accent,
                &cfg.resolved.roles.secondary,
                cfg.mode.is_dark(),
            );
        });

        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let lbl_title = gtk4::Label::new(Some(title_txt));
        lbl_title.set_halign(gtk4::Align::Fill);
        lbl_title.set_xalign(0.0);
        lbl_title.set_hexpand(true);
        lbl_title.set_width_chars(1);
        lbl_title.add_css_class("nd-row-title");
        configure_ellipsize(&lbl_title, 20);

        let badge = gtk4::Label::new(Some(badge_txt));
        badge.add_css_class("nd-badge");
        title_row.append(&lbl_title);
        title_row.append(&badge);

        let lbl_desc = gtk4::Label::new(Some(desc_txt));
        lbl_desc.add_css_class("nd-caption");
        lbl_desc.set_halign(gtk4::Align::Fill);
        lbl_desc.set_xalign(0.0);
        lbl_desc.set_hexpand(true);
        lbl_desc.set_width_chars(1);
        lbl_desc.set_tooltip_text(Some(desc_txt));
        configure_ellipsize(&lbl_desc, 26);

        btn.set_tooltip_text(Some(desc_txt));
        inner.append(&diagram);
        inner.append(&title_row);
        inner.append(&lbl_desc);
        btn.set_child(Some(&inner));

        arch_grid.attach(&btn, idx as i32, 0, 1, 1);
        arch_buttons.borrow_mut().push((profile, btn, diagram));
    }

    arch_body.append(&arch_grid);

    for (profile, btn, _) in arch_buttons.borrow().iter() {
        let prof = *profile;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().corner_override = Some(prof);
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    {
        let readout_w = arch_readout;
        let buttons_ref = Rc::clone(&arch_buttons);
        hooks.register_theme_updater(move |cfg| {
            readout_w.set_text(&format_geometry_badge(&cfg.resolved, cfg.locale));
            for (prof, btn, diag) in buttons_ref.borrow().iter() {
                if *prof == cfg.resolved.corner_profile {
                    btn.add_css_class("selected");
                } else {
                    btn.remove_css_class("selected");
                }
                diag.queue_draw();
            }
        });
    }

    arch_card
}
