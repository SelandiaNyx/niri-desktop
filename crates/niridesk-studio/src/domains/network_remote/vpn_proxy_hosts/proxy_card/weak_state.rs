//! Weak GTK handle bundle and shared mutable state context for Card `"net-proxy"`
//! (`network_remote::vpn_proxy_hosts::proxy_card`).
//!
//! - **Owns**: [`WeakProxyWidgets`], [`ProxyCardCtx`], UI state applier, sensitivity sync, raw
//!   entry collection, validation error highlighting, and feedback label helpers.
//! - **Does NOT own**: Async task spawning, confirmation dialogs, or widget construction.
//! - **Lifecycle & safety invariant**: All persistent widget references are stored exclusively as
//!   `glib::WeakRef` handles so `enable_switch`, `save_btn`, and `disable_btn` signal closures
//!   never create strong GTK reference cycles. Entries hide credentials visually
//!   without changing the values used for validation and persistence.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::ProxyProfile;
use niridesk_sys::{SystemProxyConfig, validate_no_proxy_list, validate_proxy_url};

use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state, set_disclosure_expanded};
use crate::runtime::StudioRuntime;

/// Limit an explicit reveal to one visit and one draft. Removing the
/// peek image while text is visible can trigger a GTK notification
/// after its image has already been released. Leave the image in place.
pub(super) fn conceal(entry: &gtk4::PasswordEntry) {
    if let Some(text) = entry
        .delegate()
        .and_then(|e| e.downcast::<gtk4::Text>().ok())
    {
        text.set_visibility(false);
    }
}

/// Weak references to every interactive/status widget owned by Card `"net-proxy"`.
#[derive(Clone)]
pub(super) struct WeakProxyWidgets {
    pub(super) state_badge: glib::WeakRef<gtk4::Label>,
    pub(super) enable_switch: glib::WeakRef<gtk4::Switch>,
    pub(super) http_entry: glib::WeakRef<gtk4::PasswordEntry>,
    pub(super) https_entry: glib::WeakRef<gtk4::PasswordEntry>,
    pub(super) all_entry: glib::WeakRef<gtk4::PasswordEntry>,
    pub(super) no_proxy_entry: glib::WeakRef<gtk4::PasswordEntry>,
    pub(super) feedback_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) disable_btn: glib::WeakRef<gtk4::Button>,
    pub(super) save_btn: glib::WeakRef<gtk4::Button>,
    pub(super) refresh_btn: glib::WeakRef<gtk4::Button>,
    pub(super) undo_btn: glib::WeakRef<gtk4::Button>,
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
    /// Guards programmatic `gtk4::PasswordEntry` population from flipping `user_edited`.
    pub(super) syncing_entries: Rc<Cell<bool>>,
    /// True once the user edits any proxy field so a late initial probe will not clobber input.
    pub(super) user_edited: Rc<Cell<bool>>,
    /// Tracks the last confirmed/persisted `enabled` state for exact switch rollback/cancel.
    pub(super) committed_enabled: Rc<Cell<bool>>,
    /// Serializes save, disable, and switch toggle mutations so writes cannot race.
    pub(super) busy: Rc<Cell<bool>>,
    /// Confirmation dialogs must never authorize a later revision.
    pub(super) generation: Rc<Cell<u64>>,
    /// A change or page transition invalidates a pending confirmation.
    pub(super) draft: Rc<Cell<u64>>,
    pub(super) visit: Rc<Cell<u64>>,
    pub(super) profile: Rc<RefCell<Option<ProxyProfile>>>,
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
            generation: Rc::default(),
            draft: Rc::default(),
            visit: Rc::default(),
            profile: Rc::default(),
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

    pub(super) fn writable(&self) -> bool {
        !self.runtime.read_only_mode && !self.busy.get() && self.profile.borrow().is_some()
    }

    /// Unknown and disabled are different states. A failed read may never
    /// authorize replacing the file with the form's default values.
    pub(super) fn sync_sensitivity(&self) {
        let writable = self.writable();
        for e in [
            &self.widgets.http_entry,
            &self.widgets.https_entry,
            &self.widgets.all_entry,
            &self.widgets.no_proxy_entry,
        ] {
            if let Some(e) = e.upgrade() {
                e.set_sensitive(writable);
            }
        }
        if let Some(refresh) = self.widgets.refresh_btn.upgrade() {
            refresh.set_sensitive(!self.runtime.read_only_mode && !self.busy.get());
        }
        if let Some(undo) = self.widgets.undo_btn.upgrade() {
            let available = self
                .profile
                .borrow()
                .as_ref()
                .is_some_and(ProxyProfile::can_undo);
            undo.set_visible(available && !self.runtime.read_only_mode);
            undo.set_sensitive(writable && available);
        }
        if let Some(sw) = self.widgets.enable_switch.upgrade() {
            sw.set_sensitive(writable);
        }
        if let Some(save) = self.widgets.save_btn.upgrade() {
            save.set_sensitive(writable);
        }
        if let Some(dis) = self.widgets.disable_btn.upgrade() {
            dis.set_sensitive(writable && self.committed_enabled.get());
        }
    }

    /// Apply a confirmed [`SystemProxyConfig`] snapshot to the card UI.
    pub(super) fn apply_config(&self, profile: ProxyProfile) {
        let cfg = profile.config();
        self.committed_enabled.set(cfg.enabled);
        self.set_switch_silently(cfg.enabled);

        if let Some(badge) = self.widgets.state_badge.upgrade() {
            if cfg.enabled {
                if profile.bypasses_all() {
                    set_badge_state(
                        &badge,
                        BadgeKind::Warn,
                        tr(self.loc, "免代理通配符", "Bypass rule"),
                    );
                } else {
                    set_badge_state(&badge, BadgeKind::Ok, tr(self.loc, "已设置", "Saved"));
                }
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

        {
            self.syncing_entries.set(true);
            for (widget, value) in [
                (&self.widgets.http_entry, &cfg.http_proxy),
                (&self.widgets.https_entry, &cfg.https_proxy),
                (&self.widgets.all_entry, &cfg.all_proxy),
                (&self.widgets.no_proxy_entry, &cfg.no_proxy),
            ] {
                if let Some(entry) = widget.upgrade() {
                    conceal(&entry);
                    entry.set_text(value);
                }
            }
            self.syncing_entries.set(false);
        }
        self.user_edited.set(false);
        *self.profile.borrow_mut() = Some(profile);
    }

    /// Collect raw proxy URLs and bypass list from the form entries without mutating credentials.
    pub(super) fn collect_from_entries(&self) -> Option<SystemProxyConfig> {
        // A destroyed field is never an instruction to clear a value.
        let read = |w: &glib::WeakRef<gtk4::PasswordEntry>| {
            w.upgrade().map(|e| e.text().trim().to_string())
        };
        Some(SystemProxyConfig {
            enabled: true,
            http_proxy: read(&self.widgets.http_entry)?,
            https_proxy: read(&self.widgets.https_entry)?,
            all_proxy: read(&self.widgets.all_entry)?,
            no_proxy: read(&self.widgets.no_proxy_entry)?,
        })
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
        if !marked && let Some(http_w) = self.widgets.http_entry.upgrade() {
            http_w.add_css_class("error");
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
        self.profile.borrow_mut().take();
        self.set_switch_silently(self.committed_enabled.get());
        self.expand_disclosure();
        if let Some(badge) = self.widgets.state_badge.upgrade() {
            set_badge_state(&badge, BadgeKind::Warn, tr(self.loc, "状态未知", "Unknown"));
        }
        self.set_error_feedback(err_msg, false);
    }
}
