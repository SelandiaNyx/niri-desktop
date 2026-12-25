//! Focused headless unit tests for `packages_security::passkey_vault::vault_card::lists_and_backup`.
//!
//! Avoids constructing GTK widgets so every test runs cleanly without a Wayland/X11 display.

use std::cell::{Cell, RefCell};
use std::fs;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_sys::passkey::PasskeyAlgorithm;

use super::super::{RefreshSlot, WeakRefreshSlot};
use super::passkeys::{format_passkey_subtitle, passkey_algorithm_label};
use super::{invoke_refresh, open_or_create_vault_with_passphrase};

fn unique_temp_dir(label: &str) -> std::path::PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "niridesk_vaultlist_{label}_{}_{stamp}",
        std::process::id()
    ))
}

#[test]
fn passkey_algorithm_label_and_subtitle_format_both_algorithms() {
    assert_eq!(passkey_algorithm_label(PasskeyAlgorithm::Es256), "ES256");
    assert_eq!(passkey_algorithm_label(PasskeyAlgorithm::Ed25519), "Ed25519");

    assert_eq!(
        format_passkey_subtitle("alice@example.com", PasskeyAlgorithm::Es256, 42),
        "alice@example.com · ES256 · #42"
    );
    assert_eq!(
        format_passkey_subtitle("bob", PasskeyAlgorithm::Ed25519, 0),
        "bob · Ed25519 · #0"
    );
}

#[test]
fn invoke_refresh_handles_empty_live_and_dropped_slots() {
    let calls = Rc::new(Cell::new(0_usize));
    let slot: RefreshSlot = Rc::new(RefCell::new(None));
    let weak: WeakRefreshSlot = Rc::downgrade(&slot);

    // Live slot with no callback is a no-op.
    invoke_refresh(&weak);
    assert_eq!(calls.get(), 0);

    // Live slot with callback invokes exactly once per call.
    let c = Rc::clone(&calls);
    *slot.borrow_mut() = Some(Rc::new(move || c.set(c.get() + 1)));
    invoke_refresh(&weak);
    assert_eq!(calls.get(), 1);

    // Dropped slot is a safe no-op.
    drop(slot);
    invoke_refresh(&weak);
    assert_eq!(calls.get(), 1);
}

#[test]
fn open_or_create_vault_rejects_empty_passphrase_and_corrupt_existing_file() {
    let dir = unique_temp_dir("errpaths");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");

    // Non-existent vault + empty passphrase fails fast without creating a file.
    let missing_vp = dir.join("new.ndvault");
    assert!(open_or_create_vault_with_passphrase(&missing_vp, b"").is_err());
    assert!(!missing_vp.exists());

    // Existing corrupt vault fails at envelope parsing before running Argon2id.
    let corrupt_vp = dir.join("corrupt.ndvault");
    fs::write(&corrupt_vp, b"not-a-valid-vault-envelope").expect("write corrupt vault");
    assert!(open_or_create_vault_with_passphrase(&corrupt_vp, b"passphrase").is_err());

    let _ = fs::remove_dir_all(&dir);
}
