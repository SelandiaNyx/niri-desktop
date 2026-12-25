//! Card `"configs-user-env"`: symlink-safe atomic `0600` editor for
//! `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.
//!
//! # Responsibilities
//! - `format_and_sanitize`: single-language copy formatters, Bidi/control-char display
//!   sanitization, and secret-key value masking (raw values remain untouched for editing/saving).
//! - `widgets`: constructs the exact card widget tree and exposes `WeakUserEnvWidgets` so zero
//!   strong GTK widget handles are retained by render, async, or signal closures.
//! - `state_and_persist`: shared card state, monotonic generation guard, and `spawn_blocking`
//!   atomic persistence closure.
//! - `render`: renders the row list, confirmation dialogs, and read-only/busy states.
//! - `wiring`: connects preset quick-fills, form validation/activate handlers, refresh loading,
//!   and `connect_destroy` cleanup.
//!
//! # Safety & Invariants
//! - Only writes `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf` via `niridesk-sys`.
//! - Read-only preview mode blocks every mutating action across form, presets, edit, and delete.
//! - Zero `unsafe`, zero `.unwrap()`/`.expect()` on fallible production paths, and zero strong
//!   GTK reference cycles across `refresh_btn`, `render_slot`, `trigger_load`, or row actions.

mod format_and_sanitize;
mod render;
mod state_and_persist;
mod widgets;
mod wiring;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::UiLocale;

use super::super::{ConfigsAuditHooks, VoidSyncHook};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[cfg(test)]
pub(in crate::domains::configs_audit) use format_and_sanitize::format_user_env_count_badge;

/// Build Card `"configs-user-env"` managing `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.
pub(in crate::domains::configs_audit) fn build_user_env_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, built_widgets) = widgets::build_user_env_widgets(runtime, loc);
    let weak_widgets = built_widgets.downgrade();
    let state = state_and_persist::UserEnvState::new();
    // Owned exclusively by `card.connect_destroy` so closures holding `state` never keep
    // `render_fn` alive through a strong `Rc` self-cycle.
    let render_slot: VoidSyncHook = Rc::new(RefCell::new(None));
    let render_slot_weak = Rc::downgrade(&render_slot);
    let persist_vars = state_and_persist::build_persist_vars_fn(
        runtime,
        coord,
        hooks,
        loc,
        weak_widgets.clone(),
        &state,
        render_slot_weak,
    );
    let render_fn = render::build_render_fn(
        runtime,
        loc,
        weak_widgets.clone(),
        &state,
        persist_vars.clone(),
    );
    *render_slot.borrow_mut() = Some(render_fn.clone());
    render_fn();

    wiring::wire_user_env_actions(
        &card,
        built_widgets,
        weak_widgets,
        runtime,
        coord,
        loc,
        state,
        render_slot,
        persist_vars,
    );
    card
}
