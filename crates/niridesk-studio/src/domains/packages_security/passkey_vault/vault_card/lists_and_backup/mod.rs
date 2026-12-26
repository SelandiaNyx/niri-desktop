//! Passkey list, SSH/SK key list, and encrypted `.ndvault` backup disclosure for
//! `"pkg-passkey-vault"`.
//!
//! Decomposed into cohesive submodules under `vault_card/lists_and_backup/`:
//! - `mod.rs`: shared action context (`VaultActionCtx`), read-only button guard, weak-slot
//!   refresh helper, vault open-or-create helper, and re-exports for `vault_card/mod.rs`.
//! - `passkeys.rs`: saved WebAuthn passkeys list and passphrase-gated revocation action.
//! - `ssh_keys.rs`: saved SSH/SK keys list, clipboard copy (always enabled), create, and delete.
//! - `backup_disclosure.rs`: progressive-disclosure strip for registering passkeys and
//!   exporting/importing encrypted `.ndvault` backups.
//! - `tests.rs`: focused headless unit tests for pure formatting, weak-slot invocation, and
//!   vault helper error paths.
//!
//! Cycle & safety invariants:
//! - Breaks `card -> dynamic_box -> button -> strong card` cycles via `glib::WeakRef`.
//! - Breaks `render_fn <-> trigger_refresh_slot` cycles via `WeakRefreshSlot`.
//! - Disables mutation buttons when `runtime.read_only_mode` is set while keeping copy active.
//! - Does NOT own hardware posture tiles or SSH agent settings (`posture_and_settings.rs`).

mod backup_disclosure;
mod passkeys;
mod ssh_keys;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::passkey::{
    KdfParams, MasterKeyBackend, PasskeyError, PasskeyVaultStore, UnlockedVault,
};

use super::WeakRefreshSlot;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) use self::backup_disclosure::append_advanced_backup_disclosure;
pub(super) use self::passkeys::append_passkeys_section;
pub(super) use self::ssh_keys::append_ssh_keys_section;

#[derive(Clone)]
pub(super) struct VaultActionCtx {
    pub(super) card_w: glib::WeakRef<gtk4::Box>,
    pub(super) rt: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) status_cb: Rc<dyn Fn(&str)>,
    pub(super) weak_refresh: WeakRefreshSlot,
    pub(super) loc: UiLocale,
}

pub(super) fn invoke_refresh(weak: &WeakRefreshSlot) {
    // Clone the Rc callback and drop the RefCell borrow guard before invoking `f()` so
    // synchronous `borrow_mut()` calls inside the callback cannot panic with `BorrowMutError`.
    if let Some(f) = weak.upgrade().and_then(|slot_rc| slot_rc.borrow().clone()) {
        f();
    }
}

pub(super) fn disable_if_readonly(btn: &gtk4::Button, ro: bool, loc: UiLocale) {
    if ro {
        btn.set_sensitive(false);
        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
}

/// Open an existing encrypted vault at `vp` or create a new Argon2id-protected vault if absent.
///
/// Must only be called off the GTK main thread (inside `spawn_blocking`).
pub(super) fn open_or_create_vault_with_passphrase(
    vp: &Path,
    pw: &[u8],
) -> Result<UnlockedVault, String> {
    // Attempt the strict O_NOFOLLOW open directly to avoid a `vp.is_file()` TOCTOU window;
    // create a fresh vault only when the file genuinely does not exist (`NotFound`).
    let vault = match PasskeyVaultStore::open_with_passphrase(vp, pw) {
        Ok(existing) => Ok(existing),
        Err(PasskeyError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            PasskeyVaultStore::create_with_passphrase(
                vp,
                pw,
                MasterKeyBackend::Argon2idPassphrase,
                KdfParams::production(),
            )
        }
        Err(err) => Err(err),
    };
    vault.map_err(|e| e.to_string())
}
