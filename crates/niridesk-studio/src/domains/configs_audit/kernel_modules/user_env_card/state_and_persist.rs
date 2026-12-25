//! Shared mutable state, monotonic generation guard, and `spawn_blocking` persistence closure
//! for `"configs-user-env"`.
//!
//! - **Owns**: [`UserEnvState`], [`invoke_render_weak`], and [`build_persist_vars_fn`].
//! - **Does NOT own**: widget construction (`widgets.rs`), row rendering (`render.rs`), or
//!   signal wiring (`wiring.rs`).
//! - **Safety**: Captures only [`WeakUserEnvWidgets`] and a weak `render_slot` so row delete
//!   handlers and async callbacks cannot form strong GTK cycles. Bumps `load_gen` on save start
//!   so stale in-flight reads cannot overwrite freshly saved state.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemOpsError, UserEnvEntry, load_user_env_vars, save_user_env_vars};

use super::super::super::ConfigsAuditHooks;
use super::format_and_sanitize::format_user_env_io_error;
use super::widgets::WeakUserEnvWidgets;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) type WeakVoidSyncHook = Weak<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type ClearEntriesPair = (glib::WeakRef<gtk4::Entry>, glib::WeakRef<gtk4::Entry>);
pub(super) type PersistVarsFn =
    Rc<dyn Fn(Vec<UserEnvEntry>, &'static str, Option<ClearEntriesPair>)>;

/// Shared per-card mutable state for `"configs-user-env"`.
#[derive(Clone)]
pub(super) struct UserEnvState {
    pub(super) vars: Rc<RefCell<Vec<UserEnvEntry>>>,
    pub(super) probed_once: Rc<Cell<bool>>,
    /// True only after disk state has loaded successfully (prevents overwriting existing vars on
    /// disk with an empty snapshot if the user clicks Save before load completes or after failure).
    pub(super) loaded_ok: Rc<Cell<bool>>,
    pub(super) busy: Rc<Cell<bool>>,
    /// Monotonic counter bumped on every load or save start so stale in-flight reads cannot
    /// overwrite freshly saved state or clobber button sensitivity.
    pub(super) load_gen: Rc<Cell<u64>>,
}

impl UserEnvState {
    pub(super) fn new() -> Self {
        Self {
            vars: Rc::new(RefCell::new(Vec::new())),
            probed_once: Rc::new(Cell::new(false)),
            loaded_ok: Rc::new(Cell::new(false)),
            busy: Rc::new(Cell::new(false)),
            load_gen: Rc::new(Cell::new(0)),
        }
    }

    pub(super) fn next_gen(&self) -> u64 {
        let next = self.load_gen.get().wrapping_add(1);
        self.load_gen.set(next);
        next
    }
}

pub(super) fn invoke_render_weak(weak_slot: &WeakVoidSyncHook) {
    // Clone callback and drop `RefCell` borrow before invoking to avoid re-entrant `BorrowMutError`.
    let cb = weak_slot.upgrade().and_then(|s| s.borrow().clone());
    if let Some(f) = cb {
        f();
    }
}

pub(super) fn build_persist_vars_fn(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
    weak: WeakUserEnvWidgets,
    state: &UserEnvState,
    render_slot_weak: WeakVoidSyncHook,
) -> PersistVarsFn {
    let rt = runtime.clone();
    let coord_p = coord.clone();
    let hooks_p = hooks.clone();
    let st = state.clone();
    // Weak reference breaks `render_slot -> render_fn -> row -> del_btn -> persist_vars`.
    let r_weak = render_slot_weak;

    Rc::new(
        move |next_vars: Vec<UserEnvEntry>,
              ok_toast: &'static str,
              clear_on_success: Option<ClearEntriesPair>| {
            if rt.read_only_mode || st.busy.get() {
                return;
            }
            st.busy.set(true);
            // Invalidate any earlier in-flight load before mutating disk.
            let _ = st.next_gen();
            invoke_render_weak(&r_weak);
            if let Some(st_lbl) = weak.status_lbl.upgrade() {
                st_lbl.remove_css_class("error");
            }

            let st_done = st.clone();
            let weak_done = weak.clone();
            let coord_done = coord_p.clone();
            let hooks_done = hooks_p.clone();
            let r_done = r_weak.clone();

            coord_p.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        save_user_env_vars(&next_vars)?;
                        load_user_env_vars()
                    })
                    .await
                    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?
                },
                move |res| {
                    st_done.busy.set(false);
                    match res {
                        Ok(reloaded) => {
                            *st_done.vars.borrow_mut() = reloaded;
                            st_done.probed_once.set(true);
                            st_done.loaded_ok.set(true);
                            if let Some((k_weak, v_weak)) = clear_on_success {
                                if let Some(k) = k_weak.upgrade() {
                                    k.set_text("");
                                }
                                if let Some(v) = v_weak.upgrade() {
                                    v.set_text("");
                                }
                            }
                            invoke_render_weak(&r_done);
                            hooks_done.trigger_refresh_editor_catalog();
                            if let Some(st_lbl) = weak_done.status_lbl.upgrade() {
                                st_lbl.remove_css_class("error");
                                st_lbl.set_text(ok_toast);
                            }
                            coord_done.toast(ok_toast);
                        }
                        Err(err) => {
                            invoke_render_weak(&r_done);
                            let msg = format_user_env_io_error(loc, true, &err.to_string());
                            if let Some(st_lbl) = weak_done.status_lbl.upgrade() {
                                st_lbl.add_css_class("error");
                                st_lbl.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        },
    )
}
