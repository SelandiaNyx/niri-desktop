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
//!   loops when Domain 1 itself triggers a theme update (restored via an RAII drop guard even on
//!   unwind), while callback snapshots avoid holding a `RefCell` borrow across arbitrary UI closures.
//! - **Display hygiene**: [`format_wcag_contrast_badge`] clamps non-finite or negative ratios to
//!   `0.0`, and [`compact_theme_badge_label`] strips the canonical 17-char Bidi/invisible format
//!   set and control characters before displaying theme labels in GTK.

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

/// RAII guard restoring `notifying` to its previous value when a broadcast finishes or unwinds.
struct NotifyGuard<'a> {
    flag: &'a Cell<bool>,
    prev: bool,
}

impl<'a> NotifyGuard<'a> {
    fn enter(flag: &'a Cell<bool>) -> Self {
        let prev = flag.replace(true);
        Self { flag, prev }
    }
}

impl Drop for NotifyGuard<'_> {
    fn drop(&mut self) {
        self.flag.set(self.prev);
    }
}

/// Returns `true` for the canonical 17 Unicode Bidi, invisible-format, and BOM code points.
const fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip Bidi/invisible format and control chars while collapsing whitespace runs to single spaces.
fn sanitize_theme_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_or_invisible_format(ch) || ch.is_control() {
            continue;
        }
        if prev_space && !out.is_empty() {
            out.push(' ');
        }
        out.push(ch);
        prev_space = false;
    }
    out
}

/// Compute WCAG contrast compliance tier label (`AAA` >= 7.0, `AA` >= 4.5, otherwise low).
/// Non-finite (`NaN`, `±inf`) and negative ratios normalize to `0.0` so labels never display `NaN`/`inf`.
pub(in crate::domains) fn format_wcag_contrast_badge(
    ratio: f64,
    locale: UiLocale,
) -> String {
    let ratio = if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        0.0
    };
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
    let clean = sanitize_theme_label(resolved.label(locale));
    let short = match locale {
        UiLocale::ZhCn => clean.as_str(),
        UiLocale::EnUs => clean.strip_prefix("NiriDesk ").unwrap_or(clean.as_str()),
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
        {
            let _guard = NotifyGuard::enter(&self.notifying);
            self.apply_ui_updates(&cfg);
            coord.notify_theme_changed(&cfg);
        }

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
        {
            let _guard = NotifyGuard::enter(&self.notifying);
            self.apply_ui_updates(&cfg);
            coord.notify_theme_changed(&cfg);
        }
        runtime.persist_and_broadcast_rail_style(&cfg);
    }
}
