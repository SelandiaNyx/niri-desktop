//! Canonical Studio domain viewport constants, scrollable containers, and `DomainFrame`
//! outer chrome (32px Context Bar + segmented sub-tab stack).
//!
//! Responsibilities:
//! - Expose shared clamp dimensions (`STUDIO_CLAMP_MAX_PX`, `STUDIO_CLAMP_TIGHTEN_PX`).
//! - Build single-clamped domain scrollers (`create_domain_scroller`) and pixel-flush inner
//!   sub-tab scrollers (`create_subtab_scroller`, avoiding double-clamping).
//! - Build the unified `DomainFrame` (`build_domain_frame`) shared by all 10 sub-tabbed domains,
//!   wiring `DomainCoordinator::bind_stack_motion` for reduced-motion compliance.
//!
//! Does NOT own card registration, navigation history, or individual domain sub-tab content.
//! Safety & ABI invariants:
//! - Strictly `gtk4` `v4_12` and `libadwaita` `v1_5` APIs.
//! - Zero `.unwrap()` / `.expect()` calls, zero `unsafe` blocks, and zero strong reference cycles.

use gtk4::prelude::*;

use super::icons_text::configure_ellipsize;
use crate::domains::coordinator::DomainCoordinator;
use crate::domains::subtabs::{SubtabPane, SubtabSpec, build_subtab_bar};

/// Shared content clamp width across all Studio domains (`1120px` max / `900px` tighten).
pub const STUDIO_CLAMP_MAX_PX: i32 = 1120;
pub const STUDIO_CLAMP_TIGHTEN_PX: i32 = 900;

/// Create a standard scrollable domain page container (`nd-domain-page`) clamped for 4K readability.
pub fn create_domain_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nd-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page_box.add_css_class("nd-domain-page");
    page_box.set_hexpand(true);

    let clamp = libadwaita::Clamp::builder()
        .maximum_size(STUDIO_CLAMP_MAX_PX)
        .tightening_threshold(STUDIO_CLAMP_TIGHTEN_PX)
        .hexpand(true)
        .child(&page_box)
        .build();
    scroller.set_child(Some(&clamp));
    (scroller, page_box)
}

/// Canonical scrollable viewport for every in-page segmented sub-tab across all Studio domains.
/// Keeps left/right edges pixel-flush with the Context Bar above it without double-clamping.
pub fn create_subtab_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nd-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page_box.set_hexpand(true);
    page_box.set_margin_top(4);
    page_box.set_margin_bottom(24);
    scroller.set_child(Some(&page_box));
    (scroller, page_box)
}

/// Unified outer frame for every sub-tabbed Studio domain: replaces per-domain hero boilerplate
/// with a single 32px Context Bar (segmented sub-tabs on left + live status badge on right)
/// above the scrollable sub-tab stack, recovering ~160px of permanent vertical viewport space.
pub struct DomainFrame {
    pub outer_scroller: gtk4::ScrolledWindow,
    pub pane: SubtabPane,
    pub status_badge: gtk4::Label,
    pub context_actions: gtk4::Box,
}

/// Construct the canonical outer `ScrolledWindow` + `Clamp(1120/900)` + 32px Context Bar + `Stack`
/// shared by all 10 sub-tabbed Studio domains.
pub fn build_domain_frame(
    badge_text: &str,
    subtabs: &[SubtabSpec<'_>],
    coord: &DomainCoordinator,
) -> DomainFrame {
    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nd-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(12);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(STUDIO_CLAMP_MAX_PX)
        .tightening_threshold(STUDIO_CLAMP_TIGHTEN_PX)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .transition_duration(110)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();
    for (slug, _, _, widget) in subtabs {
        stack.add_named(widget, Some(slug));
    }
    coord.bind_stack_motion(&stack);

    let bar_specs: Vec<(&'static str, &str, &str)> = subtabs
        .iter()
        .map(|(slug, label, icon, _)| (*slug, *label, *icon))
        .collect();
    let (bar_wrapper, switch_to) = build_subtab_bar(&stack, &bar_specs);
    bar_wrapper.set_hexpand(true);

    let context_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    context_bar.add_css_class("nd-context-bar");
    context_bar.set_hexpand(true);
    context_bar.set_valign(gtk4::Align::Center);

    let context_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    context_actions.set_valign(gtk4::Align::Center);

    let status_badge = gtk4::Label::new(Some(badge_text));
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-badge-accent");
    status_badge.add_css_class("nd-tabular");
    status_badge.set_hexpand(false);
    status_badge.set_valign(gtk4::Align::Center);
    configure_ellipsize(&status_badge, 30);
    status_badge.set_tooltip_text(Some(badge_text));

    context_bar.append(&bar_wrapper);
    context_bar.append(&context_actions);
    context_bar.append(&status_badge);

    let workspace_container = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    workspace_container.add_css_class("nd-subtab-workspace");
    workspace_container.set_hexpand(true);
    workspace_container.set_vexpand(true);
    workspace_container.append(&context_bar);
    workspace_container.append(&stack);
    outer_box.append(&workspace_container);

    if let Some((first, _, _, _)) = subtabs.first() {
        switch_to(first);
    }

    DomainFrame {
        outer_scroller,
        pane: SubtabPane {
            container: workspace_container,
            stack,
            switch_to,
        },
        status_badge,
        context_actions,
    }
}
