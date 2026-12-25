//! Reactive theme synchronization coordinator and WCAG contrast badge formatting
//! for Studio Domain 1 (`StudioTab::Appearance`).
//!
//! - **What this file owns**:
//!   - [`AppearanceSyncHooks`]: coordinates hero contrast badge updates, registered
//!     per-subtab theme updaters, and `DomainCoordinator` broadcasts across theme
//!     and rail-style mutations with a re-entrancy guard.
//!   - [`format_wcag_contrast_badge`] & [`compact_theme_badge_label`]: pure single-language
//!     formatters for WCAG AAA/AA contrast compliance badges.
//! - **Does NOT own**: Widget construction, sub-tab layout, or persistence I/O (delegated to
//!   `StudioRuntime`).
//! - **Synchronization invariants**: `notifying` prevents recursive `on_theme_changed` feedback
//!   loops when Domain 1 itself triggers a theme update, while callback snapshots avoid holding
//!   a `RefCell` borrow across arbitrary UI closures.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use glib::WeakRef;
use gtk4::prelude::*;
use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;

use crate::domains::DomainCoordinator;
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

type ThemeUpdater = Rc<dyn Fn(&ActiveThemeConfig)>;

/// Shared reactive coordinator keeping hero badge, Sub-tab 1 presets/archetypes, Sub-tab 2
/// rail/motion/blur, and Sub-tab 3 ecosystem summary synchronized without re-entrant borrows.
#[derive(Clone)]
pub(in crate::domains) struct AppearanceSyncHooks {
    hero_badge: WeakRef<gtk4::Label>,
    updaters: Rc<RefCell<Vec<ThemeUpdater>>>,
    notifying: Rc<Cell<bool>>,
}

/// Compute WCAG contrast compliance tier label (`AAA` >= 7.0, `AA` >= 4.5, otherwise low).
pub(in crate::domains) fn format_wcag_contrast_badge(
    ratio: f64,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::ZhCn => {
            if ratio >= 7.0 {
                format!("WCAG AAA {ratio:.1}:1")
            } else if ratio >= 4.5 {
                format!("WCAG AA {ratio:.1}:1")
            } else {
                format!("对比度偏低 {ratio:.1}:1")
            }
        }
        UiLocale::EnUs => {
            if ratio >= 7.0 {
                format!("WCAG AAA {ratio:.1}:1")
            } else if ratio >= 4.5 {
                format!("WCAG AA {ratio:.1}:1")
            } else {
                format!("Low Contrast {ratio:.1}:1")
            }
        }
    }
}

/// Format the compact hero badge combining the active theme label and ink-on-card WCAG ratio.
pub(super) fn compact_theme_badge_label(resolved: &ResolvedTheme, locale: UiLocale) -> String {
    let raw = resolved.label(locale);
    let short = match locale {
        UiLocale::ZhCn => raw,
        UiLocale::EnUs => raw.strip_prefix("NiriDesk ").unwrap_or(raw),
    };
    let ratio = resolved.roles.ink.contrast_ratio(resolved.roles.surface_card);
    format!("{short} · {}", format_wcag_contrast_badge(ratio, locale))
}

impl AppearanceSyncHooks {
    /// Create a hook coordinator bound to Domain 1's hero status badge label.
    pub(super) fn new(hero_badge: gtk4::Label) -> Self {
        Self {
            hero_badge: hero_badge.downgrade(),
            updaters: Rc::new(RefCell::new(Vec::new())),
            notifying: Rc::new(Cell::new(false)),
        }
    }

    /// Drop all registered sub-tab theme updater closures to break GTK ↔ `Rc` cycles on destroy.
    pub(super) fn clear_hooks(&self) {
        self.updaters.borrow_mut().clear();
    }

    /// Return whether this coordinator is currently broadcasting a self-initiated theme change.
    pub(super) fn is_notifying(&self) -> bool {
        self.notifying.get()
    }

    /// Register a callback invoked whenever Domain 1 or an external toggle updates theme state.
    pub(in crate::domains::appearance) fn register_theme_updater(
        &self,
        cb: impl Fn(&ActiveThemeConfig) + 'static,
    ) {
        self.updaters.borrow_mut().push(Rc::new(cb));
    }

    /// Push the latest theme configuration to the hero badge and all registered updaters.
    pub(super) fn apply_ui_updates(&self, cfg: &ActiveThemeConfig) {
        let badge_txt = compact_theme_badge_label(&cfg.resolved, cfg.locale);
        if let Some(badge) = self.hero_badge.upgrade() {
            badge.set_text(&badge_txt);
            badge.set_tooltip_text(Some(&badge_txt));
        }
        // Clone the callback vec before invoking so updaters cannot trigger RefCell borrow conflicts.
        let callbacks: Vec<ThemeUpdater> = self.updaters.borrow().iter().cloned().collect();
        for cb in callbacks {
            cb(cfg);
        }
    }

    /// Recompute theme state, fan out UI updates, and persist/broadcast theme or dock-edge changes.
    pub(in crate::domains::appearance) fn sync_theme_change(
        &self,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        edge_changed: bool,
    ) {
        let cfg = {
            let mut guard = runtime.theme_state.borrow_mut();
            guard.recompute();
            guard.clone()
        };
        self.notifying.set(true);
        self.apply_ui_updates(&cfg);
        coord.notify_theme_changed(&cfg);
        self.notifying.set(false);

        if edge_changed {
            runtime.persist_and_broadcast_dock_edge(&cfg);
        } else {
            runtime.persist_and_broadcast_theme(&cfg);
        }
    }

    /// Recompute theme state, fan out UI updates, and persist/broadcast rail-style changes.
    pub(in crate::domains::appearance) fn sync_rail_style_change(
        &self,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
    ) {
        let cfg = {
            let mut guard = runtime.theme_state.borrow_mut();
            guard.recompute();
            guard.clone()
        };
        self.notifying.set(true);
        self.apply_ui_updates(&cfg);
        coord.notify_theme_changed(&cfg);
        self.notifying.set(false);
        runtime.persist_and_broadcast_rail_style(&cfg);
    }
}
