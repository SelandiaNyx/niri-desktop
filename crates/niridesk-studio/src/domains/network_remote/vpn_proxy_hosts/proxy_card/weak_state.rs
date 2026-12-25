//! Weak GTK handle bundle and shared mutable state context for Card `"net-proxy"`
//! (`network_remote::vpn_proxy_hosts::proxy_card`).
//!
//! - **Owns**: [`WeakProxyWidgets`], [`ProxyCardCtx`], UI state applier, sensitivity sync, raw
//!   entry collection, validation error highlighting, and feedback label helpers.
//! - **Does NOT own**: Async task spawning, confirmation dialogs, or widget construction.
//! - **Lifecycle & safety invariant**: All persistent widget references are stored exclusively as
//!   `glib::WeakRef` handles so `enable_switch`, `save_btn`, and `disable_btn` signal closures
//!   never create strong GTK reference cycles. Raw proxy URLs are never masked inside `Entry`
//!   fields or collected `SystemProxyConfig` values.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemProxyConfig, validate_no_proxy_list, validate_proxy_url};

use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state, set_disclosure_expanded};
use crate::runtime::StudioRuntime;

/// Weak references to every interactive/status widget owned by Card `"net-proxy"`.
#[derive(Clone)]
pub(super) struct WeakProxyWidgets {
    pub(super) state_badge: glib::WeakRef<gtk4::Label>,
    pub(super) enable_switch: glib::WeakRef<gtk4::Switch>,
    pub(super) http_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) https_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) all_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) no_proxy_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) feedback_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) disable_btn: glib::WeakRef<gtk4::Button>,
    pub(super) save_btn: glib::WeakRef<gtk4::Button>,
    pub(super) disclosure: glib::WeakRef<gtk4::Box>,
}

/// Shared state flags and weak widget handles coordinating probe, save, disable, and toggle ops.
#[derive(Clone)]
pub(super) struct ProxyCardCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) loc: UiLocale,
    pub(super) widgets: WeakProxyWidgets,
    /// Guards programmatic `gtk4::Switch` updates from re-entering `connect_state_set`.
    pub(super) syncing_sw: Rc<Cell<bool>>,
    /// Guards programmatic `gtk4::Entry` population from flipping `user_edited`.
    pub(super) syncing_entries: Rc<Cell<bool>>,
    /// True once the user edits any proxy field so a late initial probe will not clobber input.
    pub(super) user_edited: Rc<Cell<bool>>,
    /// Tracks the last confirmed/persisted `enabled` state for exact switch rollback/cancel.
    pub(super) committed_enabled: Rc<Cell<bool>>,
    /// Serializes save, disable, and switch toggle mutations so writes cannot race.
    pub(super) busy: Rc<Cell<bool>>,
    /// Becomes `true` once the initial probe or a successful save establishes known state.
    pub(super) switch_ready: Rc<Cell<bool>>,
    /// Mirrors whether the isolated proxy drop-in is currently enabled.
    pub(super) can_disable: Rc<Cell<bool>>,
    /// Prevents a late initial probe from overwriting state after the user initiates a mutation.
    pub(super) mutation_started: Rc<Cell<bool>>,
}

impl ProxyCardCtx {
    pub(super) fn new(
        runtime: StudioRuntime,
        coord: DomainCoordinator,
        loc: UiLocale,
        widgets: WeakProxyWidgets,
    ) -> Self {
        Self {
            runtime,
            coord,
            loc,
            widgets,
            syncing_sw: Rc::new(Cell::new(false)),
            syncing_entries: Rc::new(Cell::new(false)),
            user_edited: Rc::new(Cell::new(false)),
            committed_enabled: Rc::new(Cell::new(false)),
            busy: Rc::new(Cell::new(false)),
            switch_ready: Rc::new(Cell::new(false)),
            can_disable: Rc::new(Cell::new(false)),
            mutation_started: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn set_switch_silently(&self, active: bool) {
        if let Some(sw) = self.widgets.enable_switch.upgrade() {
            self.syncing_sw.set(true);
            sw.set_active(active);
            sw.set_state(active);
            self.syncing_sw.set(false);
        }
    }

    /// Reconcile control sensitivity from `read_only_mode`, `busy`, `switch_ready`, and
    /// `can_disable` so no sibling button stays stuck disabled or enabled after errors.
    pub(super) fn sync_sensitivity(&self) {
        let writable = !self.runtime.read_only_mode && !self.busy.get();
        if let Some(sw) = self.widgets.enable_switch.upgrade() {
            sw.set_sensitive(writable && self.switch_ready.get());
        }
        if let Some(save) = self.widgets.save_btn.upgrade() {
            save.set_sensitive(writable);
        }
        if let Some(dis) = self.widgets.disable_btn.upgrade() {
            dis.set_sensitive(writable && self.can_disable.get());
        }
    }

    /// Apply a confirmed [`SystemProxyConfig`] snapshot to the card UI.
    /// When `populate_fields` is `true`, raw URLs (including any userinfo) are written verbatim
    /// to the `Entry` controls so subsequent edits and config writes remain exact.
    pub(super) fn apply_config(&self, cfg: &SystemProxyConfig, populate_fields: bool) {
        let writable = !self.runtime.read_only_mode;
        self.switch_ready.set(writable);
        self.can_disable.set(writable && cfg.enabled);
        self.committed_enabled.set(cfg.enabled);
        self.set_switch_silently(cfg.enabled);
        self.sync_sensitivity();

        if let Some(badge) = self.widgets.state_badge.upgrade() {
            if cfg.enabled {
                set_badge_state(&badge, BadgeKind::Ok, tr(self.loc, "已启用", "Active"));
            } else {
                set_badge_state(
                    &badge,
                    BadgeKind::Neutral,
                    tr(self.loc, "未启用", "Disabled"),
                );
            }
        }
        if cfg.enabled
            && let Some(disc) = self.widgets.disclosure.upgrade()
        {
            set_disclosure_expanded(&disc, true);
        }

        if populate_fields {
            self.syncing_entries.set(true);
            if let Some(e) = self.widgets.http_entry.upgrade() {
                e.set_text(&cfg.http_proxy);
            }
            if let Some(e) = self.widgets.https_entry.upgrade() {
                e.set_text(&cfg.https_proxy);
            }
            if let Some(e) = self.widgets.all_entry.upgrade() {
                e.set_text(&cfg.all_proxy);
            }
            if let Some(e) = self.widgets.no_proxy_entry.upgrade() {
                e.set_text(&cfg.no_proxy);
            }
            self.syncing_entries.set(false);
        }
    }

    /// Collect raw proxy URLs and bypass list from the form entries without mutating credentials.
    pub(super) fn collect_from_entries(&self, enabled: bool) -> SystemProxyConfig {
        let read = |w: &glib::WeakRef<gtk4::Entry>| {
            w.upgrade()
                .map(|e| e.text().trim().to_string())
                .unwrap_or_default()
        };
        SystemProxyConfig {
            enabled,
            http_proxy: read(&self.widgets.http_entry),
            https_proxy: read(&self.widgets.https_entry),
            all_proxy: read(&self.widgets.all_entry),
            no_proxy: read(&self.widgets.no_proxy_entry),
        }
    }

    pub(super) fn clear_entry_errors(&self) {
        for w in [
            &self.widgets.http_entry,
            &self.widgets.https_entry,
            &self.widgets.all_entry,
            &self.widgets.no_proxy_entry,
        ] {
            if let Some(e) = w.upgrade() {
                e.remove_css_class("error");
            }
        }
    }

    pub(super) fn mark_invalid_fields(&self, candidate: &SystemProxyConfig) {
        let mut marked = false;
        if validate_no_proxy_list(&candidate.no_proxy).is_err()
            && let Some(no_w) = self.widgets.no_proxy_entry.upgrade()
        {
            no_w.add_css_class("error");
            marked = true;
        }
        for w in [
            &self.widgets.http_entry,
            &self.widgets.https_entry,
            &self.widgets.all_entry,
        ] {
            if let Some(entry) = w.upgrade() {
                let text = entry.text();
                if !text.trim().is_empty() && validate_proxy_url(&text).is_err() {
                    entry.add_css_class("error");
                    marked = true;
                }
            }
        }
        if !marked
            && let Some(http_w) = self.widgets.http_entry.upgrade()
        {
            http_w.add_css_class("error");
        }
    }

    pub(super) fn clear_feedback_error(&self) {
        if let Some(fb) = self.widgets.feedback_lbl.upgrade() {
            fb.remove_css_class("error");
        }
    }

    pub(super) fn set_ok_feedback(&self, msg: &str, toast: bool) {
        if let Some(fb) = self.widgets.feedback_lbl.upgrade() {
            fb.remove_css_class("error");
            fb.set_text(msg);
        }
        if toast {
            self.coord.toast(msg);
        }
    }

    pub(super) fn set_error_feedback(&self, msg: &str, toast: bool) {
        if let Some(fb) = self.widgets.feedback_lbl.upgrade() {
            fb.add_css_class("error");
            fb.set_text(msg);
        }
        if toast {
            self.coord.toast(msg);
        }
    }

    pub(super) fn expand_disclosure(&self) {
        if let Some(disc) = self.widgets.disclosure.upgrade() {
            set_disclosure_expanded(&disc, true);
        }
    }

    pub(super) fn set_probe_failed(&self, err_msg: &str) {
        if let Some(badge) = self.widgets.state_badge.upgrade() {
            set_badge_state(
                &badge,
                BadgeKind::Warn,
                tr(self.loc, "探测失败", "Probe Failed"),
            );
        }
        self.set_error_feedback(err_msg, false);
    }
}
