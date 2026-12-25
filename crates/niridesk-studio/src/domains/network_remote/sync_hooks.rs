//! Cross-subtab synchronization hooks, weak hero-badge handle, and confirmation
//! dialog helpers for Studio Domain 5 (`StudioTab::NetworkRemote`).
//!
//! - **What this file owns**:
//!   - [`NetSyncHooks`]: weakly coupled refresh callbacks connecting Sub-tab 1
//!     (`wifi_interfaces`) and Sub-tab 2 (`vpn_proxy_hosts`), plus a
//!     `glib::WeakRef<gtk4::Label>` handle for the Domain 5 hero status badge
//!     and deterministic [`NetSyncHooks::clear_hooks`] teardown.
//!   - [`initial_network_badge`]: pure mapping from initial connectivity state
//!     to hero badge kind and single-language label.
//!   - [`confirm_suggested`] & [`confirm_destructive_with_cancel`]: shared
//!     `libadwaita::AlertDialog` confirmation helpers with explicit cancel hooks.
//! - **Does NOT own**: Widget construction for individual cards, sub-tab layout
//!   (`subtabs.rs`), or backend network I/O (`niridesk-sys`).
//! - **Fault-isolation & cycle-breaking invariants**:
//!   - Refresh slots store `Weak<dyn Fn()>` so sibling sub-tabs never form strong
//!     `Rc` retention cycles.
//!   - Every slot access uses `try_borrow()` / `try_borrow_mut()` and upgrades the
//!     callback before releasing the borrow, preventing re-entrant `RefCell`
//!     panics when one refresh triggers or clears another.
//!   - `hero_badge` is held solely via `glib::WeakRef<gtk4::Label>` and detached
//!     in `clear_hooks` during `connect_destroy` teardown.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use glib::WeakRef;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{BadgeKind, set_badge_state};

pub(in crate::domains) type VoidHook = Rc<RefCell<Option<Weak<dyn Fn()>>>>;

/// Weakly coupled refresh callbacks keeping active interfaces, saved profiles, and VPN/WireGuard
/// views synchronized across Sub-tab 1 and Sub-tab 2 without creating strong `Rc` cycles.
#[derive(Clone, Default)]
pub(in crate::domains) struct NetSyncHooks {
    hero_badge: WeakRef<gtk4::Label>,
    pub refresh_interfaces: VoidHook,
    pub refresh_profiles: VoidHook,
    pub refresh_vpn: VoidHook,
}

fn trigger_hook(slot: &VoidHook) {
    // Upgrade before releasing the RefCell borrow so callbacks may freely
    // re-trigger sibling hooks or invoke `clear_hooks()` without panicking.
    let cb = slot
        .try_borrow()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(Weak::upgrade));
    if let Some(f) = cb {
        f();
    }
}

fn clear_hook(slot: &VoidHook) {
    if let Ok(mut guard) = slot.try_borrow_mut() {
        *guard = None;
    }
}

impl NetSyncHooks {
    /// Create a hook coordinator storing only a `glib::WeakRef` to the hero status badge.
    pub(super) fn new(hero_badge: &gtk4::Label) -> Self {
        Self {
            hero_badge: hero_badge.downgrade(),
            refresh_interfaces: VoidHook::default(),
            refresh_profiles: VoidHook::default(),
            refresh_vpn: VoidHook::default(),
        }
    }

    /// Upgrade the weakly held hero status badge if the header widget is still alive.
    pub(super) fn hero_badge(&self) -> Option<gtk4::Label> {
        self.hero_badge.upgrade()
    }

    /// Update the hero badge state/text if the label is still alive.
    pub(super) fn apply_hero_badge(&self, kind: Option<BadgeKind>, text: &str) {
        if let (Some(kind), Some(badge)) = (kind, self.hero_badge.upgrade()) {
            set_badge_state(&badge, kind, text);
        }
    }

    /// Clear all cross-subtab refresh slots and detach the weak hero-badge handle.
    pub(super) fn clear_hooks(&self) {
        clear_hook(&self.refresh_interfaces);
        clear_hook(&self.refresh_profiles);
        clear_hook(&self.refresh_vpn);
        self.hero_badge.set(None);
    }

    pub fn trigger_interfaces(&self) {
        trigger_hook(&self.refresh_interfaces);
    }

    pub fn trigger_profiles(&self) {
        trigger_hook(&self.refresh_profiles);
    }

    pub fn trigger_vpn(&self) {
        trigger_hook(&self.refresh_vpn);
    }
}

/// Map initial NetworkManager connectivity state to its hero badge style and label.
/// Returns `None` for the badge kind when disconnected so the default frame styling applies.
pub(super) fn initial_network_badge(
    connected: Option<bool>,
    loc: UiLocale,
) -> (Option<BadgeKind>, &'static str) {
    match connected {
        Some(true) => (Some(BadgeKind::Ok), tr(loc, "网络已连通", "Connected")),
        Some(false) => (None, tr(loc, "未连接网络", "Disconnected")),
        None => (
            Some(BadgeKind::Warn),
            tr(loc, "网络服务未连接", "NetworkManager Unavailable"),
        ),
    }
}

struct ConfirmDialogCopy<'a> {
    heading: &'a str,
    body: &'a str,
    accept_label: &'a str,
    appearance: libadwaita::ResponseAppearance,
    locale: UiLocale,
}

fn present_confirm_dialog<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    copy: ConfirmDialogCopy<'_>,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    let dialog = libadwaita::AlertDialog::builder()
        .heading(copy.heading)
        .body(copy.body)
        .build();
    dialog.add_response("cancel", tr(copy.locale, "取消", "Cancel"));
    dialog.add_response("confirm", copy.accept_label);
    dialog.set_response_appearance("confirm", copy.appearance);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_slot = Rc::new(RefCell::new(Some(on_confirm)));
    let cancel_slot = Rc::new(RefCell::new(Some(on_cancel)));
    let confirm_cb = Rc::clone(&confirm_slot);
    let cancel_cb = Rc::clone(&cancel_slot);
    dialog.connect_response(None, move |_dlg, response| {
        if response == "confirm" {
            if let Some(f) = confirm_cb.borrow_mut().take() {
                f();
            }
        } else if let Some(c) = cancel_cb.borrow_mut().take() {
            c();
        }
    });
    dialog.present(parent);
}

/// Show a calm `Suggested`-appearance confirmation dialog for reversible privileged changes.
/// Keeps red `Destructive` styling strictly reserved for disruptive or irreversible actions.
pub(in crate::domains) fn confirm_suggested<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    present_confirm_dialog(
        parent,
        ConfirmDialogCopy {
            heading,
            body,
            accept_label,
            appearance: libadwaita::ResponseAppearance::Suggested,
            locale,
        },
        on_confirm,
        on_cancel,
    );
}

/// Show a `Destructive`-appearance confirmation dialog with an explicit cancel callback
/// (useful for `gtk4::Switch` controls that must revert state when the user dismisses).
pub(in crate::domains) fn confirm_destructive_with_cancel<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    present_confirm_dialog(
        parent,
        ConfirmDialogCopy {
            heading,
            body,
            accept_label,
            appearance: libadwaita::ResponseAppearance::Destructive,
            locale,
        },
        on_confirm,
        on_cancel,
    );
}
