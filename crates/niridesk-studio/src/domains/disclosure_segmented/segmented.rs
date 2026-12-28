//! Unified 28px 1-of-N segmented radio control (`build_segmented`), strong handle
//! (`SegmentedControl`), and cycle-safe weak handle (`WeakSegmentedControl`).
//!
//! Responsibilities:
//! - Group `gtk4::ToggleButton` items into a linked `.nd-segmented` radio bar.
//! - Suppress `on_select` callbacks during programmatic `set_active` updates to prevent
//!   telemetry/refresh feedback loops.
//! - Expose `WeakSegmentedControl` backed by `glib::WeakRef` so async or refresh closures
//!   never retain destroyed GTK widgets or create reference cycles.
//!
//! Does NOT own persistence, backend calls, or domain-specific option enums.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::domains::widgets_kit::set_pointer;

pub(super) fn should_activate_option<T: Copy + PartialEq>(
    val: T,
    target: T,
    currently_active: bool,
) -> bool {
    val == target && !currently_active
}

pub(super) fn is_callback_allowed(suppressed: bool, is_active: bool) -> bool {
    !suppressed && is_active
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
        // Save/restore prior suppression flag so nested programmatic updates cannot unmask it early.
        let prev = self.suppress.replace(true);
        for (opt, btn) in self.buttons.iter() {
            if should_activate_option(*opt, value, btn.is_active()) {
                btn.set_active(true);
            }
        }
        self.suppress.set(prev);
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
        let prev = self.suppress.replace(true);
        for (opt, weak) in &self.buttons {
            if *opt == value
                && let Some(btn) = weak.upgrade()
                && should_activate_option(*opt, value, btn.is_active())
            {
                btn.set_active(true);
            }
        }
        self.suppress.set(prev);
    }

    /// A device may report a value outside a row's presets. Clear the old
    /// selection so the previous device's preset is never shown as current.
    pub fn clear_active(&self) {
        let prev = self.suppress.replace(true);
        for (_, weak) in &self.buttons {
            if let Some(btn) = weak.upgrade().filter(|btn| btn.is_active()) {
                btn.set_active(false);
            }
        }
        self.suppress.set(prev);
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
            if is_callback_allowed(sup_c.get(), tb.is_active()) {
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
