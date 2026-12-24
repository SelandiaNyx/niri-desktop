//! Frozen Spatial Glass v2 list/row, radio dot, segmented control (`build_segmented`),
//! progressive disclosure (`build_disclosure`), tile grid, form grid, and pill button primitives.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use super::widgets_kit::{safe_icon, set_pointer};

// ============================================================================
// Unified 3-Tier Surface, List Row, Segmented Radio, Disclosure & Grid Primitives
// ============================================================================

/// T2a borderless hairline-separated list container (`.nd-list`).
/// Child `.nd-row` items automatically draw 1px hairline dividers via CSS `:not(:last-child)`.
pub fn build_list() -> gtk4::Box {
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    list.add_css_class("nd-list");
    list.set_hexpand(true);
    list
}

/// Handle to a T2a list row constructed by [`build_list_row`].
pub struct ListRow {
    /// Root widget to append into a [`build_list`] container (`Button` if activatable, else `Box`).
    pub root: gtk4::Widget,
    /// Present when `activatable == true` for connecting click signals directly.
    pub button: Option<gtk4::Button>,
    pub title: gtk4::Label,
    pub subtitle: Option<gtk4::Label>,
    /// Right-aligned trailing controls slot (append switches, values, badges, sliders, or buttons).
    pub trailing: gtk4::Box,
}

/// Build a canonical T2a borderless list row (`36px` single-line / `48px` with subtitle).
/// Ellipsized titles/subtitles automatically expose full text via tooltips and never widen parents.
pub fn build_list_row(
    icon: Option<&str>,
    title: &str,
    subtitle: Option<&str>,
    activatable: bool,
) -> ListRow {
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    inner.set_hexpand(true);
    inner.set_valign(gtk4::Align::Center);

    if let Some(icon_name) = icon {
        let img = safe_icon(Some(icon_name), "emblem-system-symbolic");
        img.set_pixel_size(16);
        img.add_css_class("nd-nav-icon");
        img.set_valign(gtk4::Align::Center);
        inner.append(&img);
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk4::Align::Center);

    let title_lbl = gtk4::Label::new(Some(title));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.set_halign(gtk4::Align::Fill);
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_single_line_mode(true);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    title_lbl.set_width_chars(1);
    title_lbl.set_tooltip_text(Some(title));
    text_col.append(&title_lbl);

    let sub_lbl = subtitle.map(|s| {
        let lbl = gtk4::Label::new(Some(s));
        lbl.add_css_class("nd-caption");
        lbl.set_halign(gtk4::Align::Fill);
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        lbl.set_width_chars(1);
        lbl.set_tooltip_text(Some(s));
        text_col.append(&lbl);
        lbl
    });

    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    trailing.set_valign(gtk4::Align::Center);
    trailing.set_halign(gtk4::Align::End);

    inner.append(&text_col);
    inner.append(&trailing);

    if activatable {
        let btn = gtk4::Button::builder().child(&inner).build();
        btn.add_css_class("nd-row");
        btn.set_hexpand(true);
        set_pointer(&btn);
        ListRow {
            root: btn.clone().upcast(),
            button: Some(btn),
            title: title_lbl,
            subtitle: sub_lbl,
            trailing,
        }
    } else {
        inner.add_css_class("nd-row");
        ListRow {
            root: inner.upcast(),
            button: None,
            title: title_lbl,
            subtitle: sub_lbl,
            trailing,
        }
    }
}

/// Build an 8px circular selection indicator (`.nd-radio-dot`) for selectable list rows.
pub fn build_radio_dot(active: bool) -> gtk4::Box {
    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("nd-radio-dot");
    if active {
        dot.add_css_class("active");
    }
    dot.set_valign(gtk4::Align::Center);
    dot.set_halign(gtk4::Align::Center);
    dot
}

/// Build an 11px overline group label (`.nd-group-label`) to separate sub-sections inside a card
/// without nesting bordered `.nd-subcard` boxes.
pub fn build_group_label(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("nd-group-label");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl
}

/// Unified 28px 1-of-N segmented radio control backed by grouped `gtk4::ToggleButton`s.
/// Programmatic [`Self::set_active`] updates suppress `on_select` to prevent telemetry feedback loops.
#[derive(Clone)]
pub struct SegmentedControl<T: Copy + PartialEq + 'static> {
    pub container: gtk4::Box,
    suppress: Rc<Cell<bool>>,
    buttons: Rc<Vec<(T, gtk4::ToggleButton)>>,
}

impl<T: Copy + PartialEq + 'static> SegmentedControl<T> {
    /// Update the selected option programmatically without firing `on_select`.
    pub fn set_active(&self, value: T) {
        self.suppress.set(true);
        for (opt, btn) in self.buttons.iter() {
            if *opt == value && !btn.is_active() {
                btn.set_active(true);
            }
        }
        self.suppress.set(false);
    }

    /// Enable or disable a single option (e.g. an uninstalled scheduler) without disabling peers.
    pub fn set_option_sensitive(&self, value: T, sensitive: bool) {
        for (opt, btn) in self.buttons.iter() {
            if *opt == value {
                btn.set_sensitive(sensitive);
            }
        }
    }

    /// Enable or disable all options (e.g. during `read_only_mode` or async apply).
    pub fn set_sensitive(&self, sensitive: bool) {
        for (_, btn) in self.buttons.iter() {
            btn.set_sensitive(sensitive);
        }
    }

    /// Update an option's visible label in place.
    pub fn set_option_label(&self, value: T, label: &str) {
        for (opt, btn) in self.buttons.iter() {
            if *opt == value {
                btn.set_label(label);
            }
        }
    }

    /// Update an option's tooltip in place.
    pub fn set_option_tooltip(&self, value: T, tooltip: Option<&str>) {
        for (opt, btn) in self.buttons.iter() {
            if *opt == value {
                btn.set_tooltip_text(tooltip);
            }
        }
    }

    /// Downgrade all button handles to `glib::WeakRef` so async/refresh closures never create
    /// strong reference cycles back into the segmented control container.
    pub fn downgrade(&self) -> WeakSegmentedControl<T> {
        WeakSegmentedControl {
            suppress: Rc::clone(&self.suppress),
            buttons: self
                .buttons
                .iter()
                .map(|(opt, btn)| (*opt, btn.downgrade()))
                .collect(),
        }
    }
}

/// Weak-handle view of a [`SegmentedControl`] safe to capture inside `Rc<dyn Fn()>` or async
/// callbacks without retaining destroyed GTK widgets.
#[derive(Clone)]
pub struct WeakSegmentedControl<T: Copy + PartialEq + 'static> {
    suppress: Rc<Cell<bool>>,
    buttons: Vec<(T, glib::WeakRef<gtk4::ToggleButton>)>,
}

impl<T: Copy + PartialEq + 'static> WeakSegmentedControl<T> {
    /// Update the selected option programmatically if the target button is still alive.
    pub fn set_active(&self, value: T) {
        self.suppress.set(true);
        for (opt, weak) in &self.buttons {
            if *opt == value
                && let Some(btn) = weak.upgrade()
                && !btn.is_active()
            {
                btn.set_active(true);
            }
        }
        self.suppress.set(false);
    }

    /// Enable or disable a single option if its button is still alive.
    pub fn set_option_sensitive(&self, value: T, sensitive: bool) {
        for (opt, weak) in &self.buttons {
            if *opt == value
                && let Some(btn) = weak.upgrade()
            {
                btn.set_sensitive(sensitive);
            }
        }
    }

    /// Enable or disable all still-alive options.
    pub fn set_sensitive(&self, sensitive: bool) {
        for (_, weak) in &self.buttons {
            if let Some(btn) = weak.upgrade() {
                btn.set_sensitive(sensitive);
            }
        }
    }

    /// Update an option's tooltip in place if its button is still alive.
    pub fn set_option_tooltip(&self, value: T, tooltip: Option<&str>) {
        for (opt, weak) in &self.buttons {
            if *opt == value
                && let Some(btn) = weak.upgrade()
            {
                btn.set_tooltip_text(tooltip);
            }
        }
    }
}

/// Build a unified 1-of-N segmented radio bar (`.nd-segmented` + grouped `.nd-seg-btn` items).
/// Each option tuple is `(value, label, optional_tooltip)`.
pub fn build_segmented<T: Copy + PartialEq + 'static>(
    options: &[(T, &str, Option<&str>)],
    active: T,
    on_select: impl Fn(T) + 'static,
) -> SegmentedControl<T> {
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    container.add_css_class("nd-segmented");
    container.add_css_class("linked");
    container.set_halign(gtk4::Align::Start);
    container.set_valign(gtk4::Align::Center);

    let suppress = Rc::new(Cell::new(true));
    let on_select_rc: Rc<dyn Fn(T)> = Rc::new(on_select);
    let mut buttons: Vec<(T, gtk4::ToggleButton)> = Vec::with_capacity(options.len());
    let mut first_btn: Option<gtk4::ToggleButton> = None;

    for &(val, label, tip) in options {
        let btn = gtk4::ToggleButton::with_label(label);
        btn.add_css_class("nd-seg-btn");
        btn.set_hexpand(false);
        set_pointer(&btn);
        if let Some(t) = tip {
            btn.set_tooltip_text(Some(t));
        }
        if let Some(ref group_head) = first_btn {
            btn.set_group(Some(group_head));
        } else {
            first_btn = Some(btn.clone());
        }
        btn.set_active(val == active);

        let sup_c = Rc::clone(&suppress);
        let cb_c = Rc::clone(&on_select_rc);
        btn.connect_toggled(move |tb| {
            if !sup_c.get() && tb.is_active() {
                cb_c(val);
            }
        });

        container.append(&btn);
        buttons.push((val, btn));
    }
    suppress.set(false);

    SegmentedControl {
        container,
        suppress,
        buttons: Rc::new(buttons),
    }
}

/// Build a progressive-disclosure container (`.nd-disclosure`) backed by a `ToggleButton` header
/// and `gtk4::Revealer` body with an optional summary badge.
///
/// WHY `gtk4::Revealer` instead of `gtk4::Expander`:
/// In GTK 4.18+, `GtkExpander` unparents its child while collapsed (`expanded == false`), which
/// breaks ancestor walks (`card_belongs_to_ancestor`, `expand_ancestor_expanders`, and widget-tree
/// single-language auditing). `GtkRevealer` always retains the full `parent()` chain so `Ctrl+K`
/// deep jumps into folded cards auto-expand seamlessly and copy audits inspect folded sections too.
pub fn build_disclosure(
    title: &str,
    summary_badge: Option<&str>,
    expanded: bool,
    child: &impl IsA<gtk4::Widget>,
) -> gtk4::Box {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.add_css_class("nd-disclosure");
    root.set_hexpand(true);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    hdr.set_hexpand(true);
    hdr.set_valign(gtk4::Align::Center);

    let arrow = gtk4::Image::from_icon_name(if expanded {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    });
    arrow.add_css_class("nd-disclosure-arrow");
    arrow.set_pixel_size(14);
    arrow.set_valign(gtk4::Align::Center);
    hdr.append(&arrow);

    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("nd-row-title");
    lbl.set_halign(gtk4::Align::Fill);
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_single_line_mode(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_width_chars(1);
    lbl.set_tooltip_text(Some(title));
    hdr.append(&lbl);

    if let Some(b_txt) = summary_badge {
        let badge = gtk4::Label::new(Some(b_txt));
        badge.add_css_class("nd-badge");
        badge.add_css_class("nd-tabular");
        badge.set_valign(gtk4::Align::Center);
        hdr.append(&badge);
    }

    let toggle = gtk4::ToggleButton::builder()
        .active(expanded)
        .hexpand(true)
        .child(&hdr)
        .build();
    toggle.add_css_class("nd-disclosure-toggle");
    toggle.set_focus_on_click(false);
    set_pointer(&toggle);

    let body_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body_wrap.set_margin_top(6);
    body_wrap.set_hexpand(true);
    body_wrap.append(child);

    let revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideDown)
        .transition_duration(120)
        .reveal_child(expanded)
        .hexpand(true)
        .child(&body_wrap)
        .build();
    revealer.add_css_class("nd-disclosure-body");

    let syncing = Rc::new(Cell::new(false));
    {
        let rev_w = revealer.downgrade();
        let arr_w = arrow.downgrade();
        let sync_c = Rc::clone(&syncing);
        toggle.connect_toggled(move |btn| {
            if sync_c.get() {
                return;
            }
            let active = btn.is_active();
            sync_c.set(true);
            if let Some(rev) = rev_w.upgrade() {
                rev.set_reveal_child(active);
            }
            if let Some(arr) = arr_w.upgrade() {
                arr.set_icon_name(Some(if active {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
            sync_c.set(false);
        });
    }
    {
        let tog_w = toggle.downgrade();
        let arr_w = arrow.downgrade();
        let sync_c = Rc::clone(&syncing);
        revealer.connect_reveal_child_notify(move |rev| {
            if sync_c.get() {
                return;
            }
            let revealed = rev.reveals_child();
            sync_c.set(true);
            if let Some(tog) = tog_w.upgrade() {
                tog.set_active(revealed);
            }
            if let Some(arr) = arr_w.upgrade() {
                arr.set_icon_name(Some(if revealed {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
            sync_c.set(false);
        });
    }

    root.append(&toggle);
    root.append(&revealer);
    root
}

/// Programmatically expand or collapse a container built with [`build_disclosure`].
pub fn set_disclosure_expanded(disc: &gtk4::Box, expanded: bool) {
    let mut cur = disc.first_child();
    while let Some(child) = cur {
        if let Some(rev) = child.downcast_ref::<gtk4::Revealer>() {
            rev.set_reveal_child(expanded);
            return;
        }
        cur = child.next_sibling();
    }
}

/// Query whether a container built with [`build_disclosure`] is currently expanded.
pub fn is_disclosure_expanded(disc: &gtk4::Box) -> bool {
    let mut cur = disc.first_child();
    while let Some(child) = cur {
        if let Some(rev) = child.downcast_ref::<gtk4::Revealer>() {
            return rev.reveals_child();
        }
        cur = child.next_sibling();
    }
    false
}

/// Build a responsive homogeneous tile grid (`FlowBox`) with zero extra `FlowBoxChild` chrome.
/// Use [`append_tile_to_grid`] to insert tiles with non-focusable wrappers (clean Tab navigation).
///
/// **GTK4 `FlowBox` natural-width note**: `FlowBox` computes columns from children's *natural*
/// width. Any ellipsized `Label` inside a tile must call `set_max_width_chars(N)` (e.g. `22..28`)
/// so long device/package names never inflate natural width and collapse a 2- or 3-column grid
/// into 1 column with extra vertical whitespace.
pub fn build_tile_grid(max_cols: u32) -> gtk4::FlowBox {
    let grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(max_cols.max(1))
        .column_spacing(8)
        .row_spacing(8)
        .hexpand(true)
        .build();
    grid.add_css_class("nd-tile-grid");
    grid
}

/// Insert a tile widget into a [`build_tile_grid`] `FlowBox`, setting an optional minimum width
/// (`min_child_w > 0`) for automatic reflow and marking its `FlowBoxChild` wrapper unfocusable.
pub fn append_tile_to_grid(
    grid: &gtk4::FlowBox,
    child: &impl IsA<gtk4::Widget>,
    min_child_w: i32,
) {
    if min_child_w > 0 {
        child.set_size_request(min_child_w, -1);
    }
    let fb_child = gtk4::FlowBoxChild::new();
    fb_child.set_focusable(false);
    fb_child.set_child(Some(child));
    grid.insert(&fb_child, -1);
}

/// Build a canonical 2-column form grid (`column_spacing 16`, `row_spacing 8`, homogeneous columns).
pub fn build_form_grid() -> gtk4::Grid {
    gtk4::Grid::builder()
        .column_spacing(16)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build()
}

pub fn make_pill_button(label: &str, active: bool) -> gtk4::Button {
    let b = gtk4::Button::with_label(label);
    b.add_css_class("nd-pill-btn");
    if active {
        b.add_css_class("active");
    }
    set_pointer(&b);
    b
}

pub fn set_pill_active(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn labeled_field(label: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let lbl = gtk4::Label::new(Some(label));
    lbl.add_css_class("nd-caption");
    lbl.set_halign(gtk4::Align::Start);
    widget.upcast_ref::<gtk4::Widget>().update_relation(&[
        gtk4::accessible::Relation::LabelledBy(&[lbl.upcast_ref::<gtk4::Accessible>()]),
    ]);
    col.append(&lbl);
    col.append(widget);
    col
}

