//! Toast presentation, theme listener broadcast, and shell hook dispatch for
//! `DomainCoordinator`.
//!
//! Safety invariants:
//! - Toast titles pass through whitespace-first control & Bidi sanitization before display.
//! - `notify_theme_changed` snapshots `Rc` listeners and drops the `RefCell` borrow before
//!   invocation so listeners can safely register, prune, or clear coordinator state.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};

use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::runtime::ActiveThemeConfig;

use super::{DomainCoordinator, ThemeListener};

const MAX_TOAST_CHARS: usize = 240;

/// Sanitize single-line toast banner text: collapse `\r`, `\n`, `\t`, and all Unicode
/// whitespace BEFORE filtering `is_control()`, strip Bidi/format/control chars, bound
/// allocation inside the loop to `MAX_TOAST_CHARS`, and trim trailing space before `'…'`.
///
/// Kept local (not delegated to `sanitize_single_line`) because toast copy intentionally
/// trims spaces immediately preceding an existing literal `'…'` (e.g. `"Loading  …" -> "Loading…"`).
pub(super) fn sanitize_toast_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_TOAST_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space && ch != '…') + 1;
        if out_len.saturating_add(need) > MAX_TOAST_CHARS {
            truncated = true;
            break;
        }
        if pending_space && ch != '…' {
            out.push(' ');
            out_len += 1;
        }
        pending_space = false;
        out.push(ch);
        out_len += 1;
    }
    if truncated {
        while out_len >= MAX_TOAST_CHARS && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Only the operation that started this notice may dismiss it. The source
/// removes itself before presenting, so cancellation can never remove a
/// recycled GLib source ID. A stale generation drops the guard as well.
struct PendingNotice {
    source: Rc<RefCell<Option<glib::SourceId>>>,
    displayed: Rc<RefCell<Option<glib::WeakRef<libadwaita::Toast>>>>,
}

impl Drop for PendingNotice {
    fn drop(&mut self) {
        if let Some(id) = self.source.take() {
            id.remove();
        }
        if let Some(toast) = self.displayed.take().and_then(|t| t.upgrade()) {
            toast.dismiss();
        }
    }
}

/// Weak feedback routes for callbacks that can outlive a row or a dialog.
/// Keep the most recent result inside the active sheet, clear of its buttons.
#[derive(Clone)]
pub(crate) struct Feedback {
    overlay: glib::WeakRef<libadwaita::ToastOverlay>,
    local: Vec<glib::WeakRef<gtk4::Label>>,
    active: Rc<RefCell<Vec<glib::WeakRef<libadwaita::Toast>>>>,
    generation: Rc<Cell<u64>>,
    started: u64,
    locale: UiLocale,
}

impl Feedback {
    /// Prefer the uppermost in-window dialog while mapped. A completed save
    /// can still report to the main overlay if the user dismissed the dialog.
    pub(crate) fn in_dialog(&self, status: &gtk4::Label) -> Self {
        let mut next = self.clone();
        next.local.push(status.downgrade());
        next
    }

    pub(crate) fn current(&self) -> bool {
        self.started == self.generation.get() && self.overlay.upgrade().is_some()
    }

    pub(crate) fn toast(&self, message: &str) {
        if self.current() {
            for weak in self.local.iter().rev() {
                if let Some(status) = weak.upgrade()
                    && status.parent().is_some_and(|parent| parent.is_mapped())
                {
                    status.set_text(&sanitize_toast_text(message));
                    status.set_visible(true);
                    return;
                }
            }
            self.present(
                libadwaita::Toast::builder()
                    .title(sanitize_toast_text(message))
                    .use_markup(false)
                    .timeout(3)
                    .build(),
            );
        }
    }

    fn present(&self, toast: libadwaita::Toast) {
        let Some(overlay) = self.overlay.upgrade() else {
            return;
        };
        let mut active = self.active.borrow_mut();
        active.retain(|w| w.upgrade().is_some());
        active.push(toast.downgrade());
        drop(active);
        overlay.add_toast(toast);
        crate::i18n_helpers::localize_gtk_stock_chrome(
            overlay.upcast_ref::<gtk4::Widget>(),
            self.locale,
        );
    }
}

impl DomainCoordinator {
    pub(crate) fn feedback(&self) -> Feedback {
        Feedback {
            overlay: self.toast_overlay.clone(),
            local: Vec::new(),
            active: self.active_toasts.clone(),
            generation: self.generation.clone(),
            started: self.generation(),
            locale: self.locale.get(),
        }
    }

    /// Avoid flashing a progress message for fast local probes. Holding the
    /// guard across an operation keeps its lifetime independent of other toasts.
    #[must_use]
    pub(crate) fn progress_notice(&self, msg: &str) -> impl Drop + use<> {
        let guard = PendingNotice {
            source: Rc::default(),
            displayed: Rc::default(),
        };
        let source = guard.source.clone();
        let displayed = guard.displayed.clone();
        let coord = self.clone();
        let generation = self.generation();
        let clean = sanitize_toast_text(msg);
        let timer = glib::timeout_add_local_once(Duration::from_millis(200), move || {
            source.take();
            if coord.generation() != generation
                || !coord.toast_overlay.upgrade().is_some_and(|w| w.is_mapped())
            {
                return;
            }
            let toast = libadwaita::Toast::builder()
                .title(clean)
                .use_markup(false)
                .timeout(0)
                .build();
            *displayed.borrow_mut() = Some(toast.downgrade());
            toast.connect_dismissed(move |_| {
                displayed.take();
            });
            coord.present_toast(toast);
        });
        *guard.source.borrow_mut() = Some(timer);
        guard
    }

    /// Open the first-run OOBE welcome wizard overlay if installed by the Studio window shell.
    pub fn open_oobe_wizard(&self) {
        let hook = self.open_oobe_hook.borrow().clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    pub fn present_toast(&self, toast: libadwaita::Toast) {
        self.feedback().present(toast);
    }

    pub fn toast(&self, msg: &str) {
        self.feedback().toast(msg);
    }

    /// Dismiss all active toasts using Libadwaita 1.0+ `Toast::dismiss()` (compatible with
    /// Libadwaita 1.5 without requiring `adw_toast_overlay_dismiss_all` from 1.7+).
    pub fn dismiss_all_toasts(&self) {
        let toasts: Vec<libadwaita::Toast> = self
            .active_toasts
            .borrow_mut()
            .drain(..)
            .filter_map(|w| w.upgrade())
            .collect();
        for toast in toasts {
            toast.dismiss();
        }
    }

    pub fn on_theme_changed(&self, listener: impl Fn(&ActiveThemeConfig) + 'static) {
        self.theme_listeners
            .borrow_mut()
            .push((self.building_tab.get(), Rc::new(listener)));
    }

    pub fn notify_theme_changed(&self, cfg: &ActiveThemeConfig) {
        // Snapshot callbacks so listeners may re-entrantly register, prune, or clear safely.
        let listeners: Vec<ThemeListener> = self
            .theme_listeners
            .borrow()
            .iter()
            .map(|(_, cb)| Rc::clone(cb))
            .collect();
        for cb in listeners {
            cb(cfg);
        }
    }

    pub fn request_locale_switch(&self, locale: UiLocale) {
        let cb_opt = self.locale_switch_hook.borrow().clone();
        if let Some(cb) = cb_opt {
            cb(locale);
        }
    }

    pub fn navigate_to(&self, tab: StudioTab, card_id: &'static str) {
        let cb_opt = self.navigate_card_hook.borrow().clone();
        if let Some(cb) = cb_opt {
            cb(tab, card_id);
        }
    }
}
