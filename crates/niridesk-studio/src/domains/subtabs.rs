//! Segmented horizontal sub-tab bar and `gtk4::Stack` workspace builder (`build_subtab_workspace`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;

use super::coordinator::{SubtabSwitchFn, scroll_pill_horizontally_into_view};
use super::widgets_kit::{safe_icon, set_pointer};

// ============================================================================
// Reusable In-Page Segmented Sub-Tab Workspace
// ============================================================================
//
// WHY: long domains used to stack 6-10 cards in one endless vertical scroll. A segmented pill
// bar + `gtk4::Stack` lets a domain split into a few focused sub-pages while each sub-page keeps
// its own `ScrolledWindow` (so `register_card_in_subtab` can scroll the correct viewport).

/// One sub-tab descriptor: `(slug, localized label, symbolic icon name, page widget)`.
pub type SubtabSpec<'a> = (&'static str, &'a str, &'a str, gtk4::Widget);

/// Handle to a constructed sub-tab workspace.
pub struct SubtabPane {
    /// Vertical container: segmented bar on top, `stack` below (append this to the domain page).
    pub container: gtk4::Box,
    /// The page stack; children are named by sub-tab slug.
    pub stack: gtk4::Stack,
    /// Switch to a sub-tab by slug (unknown slugs are ignored safely, never panic).
    pub switch_to: SubtabSwitchFn,
}

fn cancel_pill_sources(slot: &RefCell<[Option<glib::SourceId>; 2]>) {
    let pending = {
        let mut g = slot.borrow_mut();
        [g[0].take(), g[1].take()]
    };
    for src in pending.into_iter().flatten() {
        src.remove();
    }
}

/// Build a segmented pill-tab bar (`.nd-subtab-bar` / `.nd-subtab-btn`) driving `stack`,
/// wrapped in a non-width-propagating horizontal `GtkScrolledWindow` so long `en_US` 5-tab
/// labels never force the `1120px` Studio window wider.
///
/// Every `(slug, ..)` in `tabs` must already be a named child of `stack` (or be added by the
/// caller before the switcher is invoked); missing children are skipped without warnings so a
/// partially-built domain degrades instead of emitting `GtkStack` criticals.
pub fn build_subtab_bar(
    stack: &gtk4::Stack,
    tabs: &[(&'static str, &str, &str)],
) -> (gtk4::Box, SubtabSwitchFn) {
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    bar.add_css_class("nd-subtab-bar");
    bar.set_halign(gtk4::Align::Start);

    type SubtabButtons = Rc<RefCell<Vec<(&'static str, glib::WeakRef<gtk4::Button>)>>>;
    let buttons: SubtabButtons = Rc::new(RefCell::new(Vec::with_capacity(tabs.len())));
    let mut created_btns: Vec<(&'static str, gtk4::Button)> = Vec::with_capacity(tabs.len());
    for (slug, label, icon_name) in tabs {
        let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        let icon = safe_icon(Some(icon_name), "view-grid-symbolic");
        icon.set_pixel_size(15);
        let lbl = gtk4::Label::new(Some(label));
        inner.append(&icon);
        inner.append(&lbl);
        let btn = gtk4::Button::builder().child(&inner).build();
        btn.add_css_class("nd-subtab-btn");
        btn.update_property(&[gtk4::accessible::Property::Label(label)]);
        set_pointer(&btn);
        bar.append(&btn);
        buttons.borrow_mut().push((slug, btn.downgrade()));
        created_btns.push((slug, btn));
    }

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&bar)
        .build();

    let pill_scroll_gen = Rc::new(Cell::new(0_u64));
    let pill_scroll_sources: Rc<RefCell<[Option<glib::SourceId>; 2]>> =
        Rc::new(RefCell::new([None, None]));
    let switch_to: SubtabSwitchFn = {
        let st_weak = stack.downgrade();
        let btns = Rc::clone(&buttons);
        let sc_weak = scroller.downgrade();
        let bar_weak = bar.downgrade();
        let pgen = Rc::clone(&pill_scroll_gen);
        let sources = Rc::clone(&pill_scroll_sources);
        Rc::new(move |slug: &str| {
            let Some(st) = st_weak.upgrade() else {
                cancel_pill_sources(&sources);
                return;
            };
            if st.child_by_name(slug).is_none() {
                return;
            }
            st.set_visible_child_name(slug);
            let mut active_btn: Option<gtk4::Button> = None;
            for (s, bw) in btns.borrow().iter() {
                let Some(b) = bw.upgrade() else {
                    continue;
                };
                let active = *s == slug;
                if active {
                    b.add_css_class("active");
                    active_btn = Some(b);
                } else {
                    b.remove_css_class("active");
                }
            }
            cancel_pill_sources(&sources);
            if let Some(btn) = active_btn
                && let (Some(sc), Some(bar_root)) = (sc_weak.upgrade(), bar_weak.upgrade())
            {
                let next_gen = pgen.get().wrapping_add(1);
                pgen.set(next_gen);

                let btn_weak = btn.downgrade();
                scroll_pill_horizontally_into_view(&sc, btn.upcast_ref(), bar_root.upcast_ref());
                let make_pill_pass = |slot_idx: usize| {
                    let sc_w = sc_weak.clone();
                    let b_w = btn_weak.clone();
                    let root_w = bar_weak.clone();
                    let gen_ref = Rc::clone(&pgen);
                    let src_ref = Rc::clone(&sources);
                    move || {
                        if gen_ref.get() != next_gen {
                            return;
                        }
                        if let Some(slot) = src_ref.borrow_mut().get_mut(slot_idx) {
                            *slot = None;
                        }
                        if let (Some(sc), Some(b), Some(root)) =
                            (sc_w.upgrade(), b_w.upgrade(), root_w.upgrade())
                        {
                            scroll_pill_horizontally_into_view(
                                &sc,
                                b.upcast_ref(),
                                root.upcast_ref(),
                            );
                        }
                    }
                };
                let idle_id = glib::idle_add_local_once(make_pill_pass(0));
                let delay_id =
                    glib::timeout_add_local_once(Duration::from_millis(90), make_pill_pass(1));
                *sources.borrow_mut() = [Some(idle_id), Some(delay_id)];
            }
        })
    };

    {
        let src_unmap = Rc::clone(&pill_scroll_sources);
        bar.connect_unmap(move |_| cancel_pill_sources(&src_unmap));
    }
    {
        let src_destroy = Rc::clone(&pill_scroll_sources);
        bar.connect_destroy(move |_| cancel_pill_sources(&src_destroy));
    }

    for (slug, btn) in &created_btns {
        let sw = Rc::clone(&switch_to);
        let target: &'static str = slug;
        btn.connect_clicked(move |_| sw(target));
    }

    let wrapper = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    wrapper.set_hexpand(true);
    wrapper.append(&scroller);

    (wrapper, switch_to)
}

/// Build a complete segmented sub-tab workspace from `(slug, label, icon_name, widget)` tuples.
/// The first tab is shown initially.
pub fn build_subtab_workspace(tabs: &[SubtabSpec<'_>]) -> SubtabPane {
    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .transition_duration(110)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();
    for (slug, _, _, widget) in tabs {
        stack.add_named(widget, Some(slug));
    }
    let bar_specs: Vec<(&'static str, &str, &str)> = tabs
        .iter()
        .map(|(slug, label, icon, _)| (*slug, *label, *icon))
        .collect();
    let (bar, switch_to) = build_subtab_bar(&stack, &bar_specs);

    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    container.add_css_class("nd-subtab-workspace");
    container.set_hexpand(true);
    container.set_vexpand(true);
    container.append(&bar);
    container.append(&stack);

    if let Some((first, _, _, _)) = tabs.first() {
        switch_to(first);
    }
    SubtabPane {
        container,
        stack,
        switch_to,
    }
}

