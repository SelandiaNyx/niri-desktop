//! Focused headless unit tests for `packages_security::passkey_vault::vault_card::lists_and_backup`.
//!
//! Avoids constructing GTK widgets, reading host paths, or mutating process environment variables
//! so every test runs deterministically without a Wayland/X11 display.

use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_sys::passkey::{
    KdfParams, MasterKeyBackend, PasskeyAlgorithm, PasskeyPublicIndex, PasskeyPublicRecord,
    PasskeyVaultEnvelope,
};

use super::super::{RefreshSlot, WeakRefreshSlot};
use super::passkeys::{format_passkey_subtitle, passkey_algorithm_label};
use super::{invoke_refresh, open_or_create_vault_with_passphrase};

type SubtitleCase = (&'static str, PasskeyAlgorithm, u32, &'static str);
type InvalidKdfCase = (&'static str, u32, u32, u32);
type InvalidFieldCase = (&'static str, &'static str, &'static str, &'static str);

/// Matches `niridesk_sys::passkey::vault::MAX_VAULT_FILE_BYTES` (16 MiB).
const MAX_VAULT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const VALID_SALT_B64: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="; // 32 zero bytes
const VALID_NONCE_B64: &str = "AAAAAAAAAAAAAAAA"; // 12 zero bytes
const SHORT_SALT_B64: &str = "AAAAAAAAAAAAAAAAAAAAAA=="; // 16 zero bytes
const SHORT_NONCE_B64: &str = "AAAAAAAAAAA="; // 8 zero bytes

static NEXT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped under `std::env::temp_dir()` for deterministic cleanup.
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let seq = NEXT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "niridesk_vaultlist_{label}_{}_{stamp}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn minimal_envelope(version: u32, kdf: KdfParams) -> PasskeyVaultEnvelope {
    PasskeyVaultEnvelope {
        version,
        backend: MasterKeyBackend::Argon2idPassphrase,
        kdf,
        salt_b64: VALID_SALT_B64.to_string(),
        nonce_b64: VALID_NONCE_B64.to_string(),
        public_index: PasskeyPublicIndex::default(),
        ciphertext_b64: "AAAAAAAAAAAAAAAAAAAAAA==".to_string(),
    }
}

fn safe_minimal_kdf() -> KdfParams {
    KdfParams {
        mem_kib: 1_024,
        iterations: 1,
        parallelism: 1,
    }
}

#[test]
fn passkey_algorithm_label_and_subtitle_format_all_edge_cases() {
    const {
        assert!(MAX_VAULT_FILE_BYTES == 16 * 1024 * 1024);
        assert!(VALID_SALT_B64.len() == 44);
        assert!(VALID_NONCE_B64.len() == 16);
    }

    assert_eq!(passkey_algorithm_label(PasskeyAlgorithm::Es256), "ES256");
    assert_eq!(passkey_algorithm_label(PasskeyAlgorithm::Ed25519), "Ed25519");
    assert_ne!(
        passkey_algorithm_label(PasskeyAlgorithm::Es256),
        passkey_algorithm_label(PasskeyAlgorithm::Ed25519)
    );

    let cases: [SubtitleCase; 6] = [
        (
            "alice@example.com",
            PasskeyAlgorithm::Es256,
            42,
            "alice@example.com · ES256 · #42",
        ),
        ("bob", PasskeyAlgorithm::Ed25519, 0, "bob · Ed25519 · #0"),
        ("", PasskeyAlgorithm::Es256, 1, " · ES256 · #1"),
        (
            "max-user",
            PasskeyAlgorithm::Ed25519,
            u32::MAX,
            "max-user · Ed25519 · #4294967295",
        ),
        (
            "用户 · 🔑",
            PasskeyAlgorithm::Es256,
            7,
            "用户 · 🔑 · ES256 · #7",
        ),
        (
            "  spaced name  ",
            PasskeyAlgorithm::Ed25519,
            99,
            "  spaced name   · Ed25519 · #99",
        ),
    ];
    for (user_name, alg, sign_count, expected) in cases {
        assert_eq!(format_passkey_subtitle(user_name, alg, sign_count), expected);
    }
}

#[test]
fn invoke_refresh_handles_default_weak_empty_live_and_dropped_slots() {
    let calls = Rc::new(Cell::new(0_usize));

    // Unattached default weak slot is a safe no-op.
    let detached: WeakRefreshSlot = WeakRefreshSlot::new();
    invoke_refresh(&detached);
    assert_eq!(calls.get(), 0);

    let slot: RefreshSlot = Rc::new(RefCell::new(None));
    let weak: WeakRefreshSlot = Rc::downgrade(&slot);

    // Live slot with no callback is a no-op.
    invoke_refresh(&weak);
    assert_eq!(calls.get(), 0);

    // Live slot with callback invokes exactly once per call.
    let c = Rc::clone(&calls);
    *slot.borrow_mut() = Some(Rc::new(move || c.set(c.get() + 1)));
    invoke_refresh(&weak);
    invoke_refresh(&weak);
    assert_eq!(calls.get(), 2);

    // Dropped slot is a safe no-op.
    drop(slot);
    invoke_refresh(&weak);
    assert_eq!(calls.get(), 2);
}

#[test]
fn invoke_refresh_reflects_replacement_clearing_and_nested_immutable_borrow() {
    let first_calls = Rc::new(Cell::new(0_usize));
    let second_calls = Rc::new(Cell::new(0_usize));
    let observed_some = Rc::new(Cell::new(false));

    let slot: RefreshSlot = Rc::new(RefCell::new(None));
    let weak: WeakRefreshSlot = Rc::downgrade(&slot);

    let fc = Rc::clone(&first_calls);
    *slot.borrow_mut() = Some(Rc::new(move || fc.set(fc.get() + 1)));
    invoke_refresh(&weak);
    assert_eq!((first_calls.get(), second_calls.get()), (1, 0));

    // Replacing the callback between calls routes subsequent invocations to the new closure.
    let sc = Rc::clone(&second_calls);
    let os = Rc::clone(&observed_some);
    let slot_reader = Rc::clone(&slot);
    *slot.borrow_mut() = Some(Rc::new(move || {
        // Re-borrowing the slot succeeds after `invoke_refresh` drops its borrow guard.
        os.set(slot_reader.borrow().is_some());
        sc.set(sc.get() + 1);
    }));
    invoke_refresh(&weak);
    invoke_refresh(&weak);
    assert_eq!((first_calls.get(), second_calls.get()), (1, 2));
    assert!(observed_some.get());

    // Clearing the slot turns subsequent refreshes back into safe no-ops.
    slot.borrow_mut().take();
    invoke_refresh(&weak);
    assert_eq!((first_calls.get(), second_calls.get()), (1, 2));
}

#[test]
fn invoke_refresh_allows_reentrant_borrow_mut_inside_callback() {
    let first_calls = Rc::new(Cell::new(0_usize));
    let second_calls = Rc::new(Cell::new(0_usize));

    let slot: RefreshSlot = Rc::new(RefCell::new(None));
    let weak: WeakRefreshSlot = Rc::downgrade(&slot);

    let fc = Rc::clone(&first_calls);
    let sc = Rc::clone(&second_calls);
    let slot_mut = Rc::clone(&slot);
    let weak_inner = weak.clone();
    *slot.borrow_mut() = Some(Rc::new(move || {
        fc.set(fc.get() + 1);
        // Replacing the slot synchronously inside the callback must not panic with BorrowMutError.
        let sc_next = Rc::clone(&sc);
        let slot_clear = Rc::clone(&slot_mut);
        *slot_mut.borrow_mut() = Some(Rc::new(move || {
            sc_next.set(sc_next.get() + 1);
            slot_clear.borrow_mut().take();
        }));
        // Re-entrant invoke_refresh should observe and run the replacement callback.
        invoke_refresh(&weak_inner);
    }));

    invoke_refresh(&weak);
    assert_eq!((first_calls.get(), second_calls.get()), (1, 1));
    assert!(slot.borrow().is_none());

    // Further calls after re-entrant clearing remain safe no-ops.
    invoke_refresh(&weak);
    assert_eq!((first_calls.get(), second_calls.get()), (1, 1));
}

#[test]
fn open_or_create_vault_rejects_empty_passphrase_without_creating_paths() {
    let tmp = TempDirGuard::new("emptypw");

    let missing_vp = tmp.path().join("new.ndvault");
    let err = open_or_create_vault_with_passphrase(&missing_vp, b"")
        .err()
        .expect("empty passphrase must fail");
    assert!(
        err.to_ascii_lowercase().contains("passphrase"),
        "unexpected error: {err}"
    );
    assert!(!missing_vp.exists());

    // Missing nested parent directory must not be created when passphrase validation fails.
    let nested_dir = tmp.path().join("uncreated_parent");
    let nested_vp = nested_dir.join("new.ndvault");
    assert!(open_or_create_vault_with_passphrase(&nested_vp, b"").is_err());
    assert!(!nested_dir.exists());
    assert!(!nested_vp.exists());
}

#[test]
fn open_or_create_vault_rejects_corrupt_empty_and_malformed_files_without_overwrite() {
    let tmp = TempDirGuard::new("corrupt");

    let payloads: [(&str, &[u8]); 5] = [
        ("non_json.ndvault", b"not-a-valid-vault-envelope"),
        ("empty.ndvault", b""),
        ("empty_obj.ndvault", b"{}"),
        ("invalid_utf8.ndvault", &[0xff, 0xfe, 0x00, 0x80]),
        ("truncated.ndvault", b"{\"version\":1,\"backend\":"),
    ];

    for (name, bytes) in payloads {
        let vp = tmp.path().join(name);
        fs::write(&vp, bytes).expect("write malformed vault");
        let err = open_or_create_vault_with_passphrase(&vp, b"passphrase")
            .err()
            .expect("malformed vault must fail");
        assert!(!err.is_empty(), "expected non-empty error for {name}");
        assert_eq!(
            fs::read(&vp).expect("re-read malformed vault"),
            bytes,
            "failed open must not overwrite {name}"
        );
    }
}

#[test]
fn open_or_create_vault_rejects_bad_version_and_unsafe_kdf_before_argon2() {
    let tmp = TempDirGuard::new("badenv");
    let safe_kdf = safe_minimal_kdf();

    for bad_version in [0_u32, 2_u32, u32::MAX] {
        let vp = tmp.path().join(format!("ver_{bad_version}.ndvault"));
        let raw = serde_json::to_vec(&minimal_envelope(bad_version, safe_kdf))
            .expect("serialize bad version envelope");
        fs::write(&vp, &raw).expect("write bad version vault");
        let err = open_or_create_vault_with_passphrase(&vp, b"passphrase")
            .err()
            .expect("unsupported version must fail");
        assert!(
            err.contains("version"),
            "expected version error for v{bad_version}, got: {err}"
        );
        assert_eq!(fs::read(&vp).expect("verify untouched"), raw);
    }

    let bad_kdfs: [InvalidKdfCase; 6] = [
        ("mem_low", 1_023, 1, 1),
        ("mem_high", 524_289, 1, 1),
        ("iter_zero", 1_024, 0, 1),
        ("iter_high", 1_024, 17, 1),
        ("par_zero", 1_024, 1, 0),
        ("par_high", 1_024, 1, 9),
    ];
    for (label, mem_kib, iterations, parallelism) in bad_kdfs {
        let vp = tmp.path().join(format!("kdf_{label}.ndvault"));
        let env = minimal_envelope(
            1,
            KdfParams {
                mem_kib,
                iterations,
                parallelism,
            },
        );
        let raw = serde_json::to_vec(&env).expect("serialize bad kdf envelope");
        fs::write(&vp, &raw).expect("write bad kdf vault");
        let err = open_or_create_vault_with_passphrase(&vp, b"passphrase")
            .err()
            .expect("out-of-range KDF must fail before Argon2id");
        assert!(
            err.contains("Argon2id"),
            "expected Argon2id bound error for {label}, got: {err}"
        );
        assert_eq!(fs::read(&vp).expect("verify untouched"), raw);
    }
}

#[test]
fn open_or_create_vault_rejects_invalid_base64_and_wrong_field_lengths() {
    let tmp = TempDirGuard::new("badb64");
    let safe_kdf = safe_minimal_kdf();

    let cases: [InvalidFieldCase; 5] = [
        ("bad_salt_b64", "!!!bad!!!", VALID_NONCE_B64, "AAAA"),
        ("short_salt", SHORT_SALT_B64, VALID_NONCE_B64, "AAAA"),
        ("bad_nonce_b64", VALID_SALT_B64, "!!!bad!!!", "AAAA"),
        ("short_nonce", VALID_SALT_B64, SHORT_NONCE_B64, "AAAA"),
        ("bad_ct_b64", VALID_SALT_B64, VALID_NONCE_B64, "!!!bad!!!"),
    ];

    for (label, salt_b64, nonce_b64, ciphertext_b64) in cases {
        let vp = tmp.path().join(format!("{label}.ndvault"));
        let mut env = minimal_envelope(1, safe_kdf);
        env.salt_b64 = salt_b64.to_string();
        env.nonce_b64 = nonce_b64.to_string();
        env.ciphertext_b64 = ciphertext_b64.to_string();
        let raw = serde_json::to_vec(&env).expect("serialize invalid field envelope");
        fs::write(&vp, &raw).expect("write invalid field vault");
        assert!(
            open_or_create_vault_with_passphrase(&vp, b"passphrase").is_err(),
            "expected failure for {label}"
        );
        assert_eq!(fs::read(&vp).expect("verify untouched"), raw);
    }
}

#[test]
fn open_or_create_vault_rejects_symlinks_directories_oversized_and_file_parent() {
    let tmp = TempDirGuard::new("fsbounds");

    // Symlink pointing to a non-existent target must fail closed without creating the target.
    let missing_target = tmp.path().join("missing_target.ndvault");
    let dangling_link = tmp.path().join("dangling.ndvault");
    symlink(&missing_target, &dangling_link).expect("create dangling symlink");
    assert!(open_or_create_vault_with_passphrase(&dangling_link, b"passphrase").is_err());
    assert!(!missing_target.exists());

    // Symlink pointing to an existing file must also fail closed.
    let real_target = tmp.path().join("real_target.ndvault");
    fs::write(&real_target, b"{}").expect("write real target");
    let live_link = tmp.path().join("live_link.ndvault");
    symlink(&real_target, &live_link).expect("create live symlink");
    let link_err = open_or_create_vault_with_passphrase(&live_link, b"passphrase")
        .err()
        .expect("symlinked vault must be rejected");
    assert!(
        link_err.to_ascii_lowercase().contains("symlink"),
        "unexpected symlink error: {link_err}"
    );

    // Existing directory at the vault path must not be clobbered.
    let dir_vp = tmp.path().join("dir_as_vault");
    fs::create_dir(&dir_vp).expect("create dir at vault path");
    assert!(open_or_create_vault_with_passphrase(&dir_vp, b"passphrase").is_err());
    assert!(dir_vp.is_dir());

    // Sparse oversized file (> 16 MiB) must fail fast at the size gate without full read.
    let huge_vp = tmp.path().join("huge.ndvault");
    let huge_file = File::create(&huge_vp).expect("create sparse file");
    huge_file
        .set_len(MAX_VAULT_FILE_BYTES + 1)
        .expect("set sparse length");
    drop(huge_file);
    assert!(open_or_create_vault_with_passphrase(&huge_vp, b"passphrase").is_err());

    // Regular file used as parent directory must fail cleanly.
    let file_parent = tmp.path().join("not_a_dir");
    fs::write(&file_parent, b"blocker").expect("write blocker file");
    let blocked_vp = file_parent.join("child.ndvault");
    assert!(open_or_create_vault_with_passphrase(&blocked_vp, b"passphrase").is_err());
}

#[test]
fn open_or_create_vault_creates_private_vault_reopens_and_detects_tamper() {
    let tmp = TempDirGuard::new("roundtrip");
    let parent_dir = tmp.path().join("private_vault_dir");
    let vp = parent_dir.join("passkeys.ndvault");
    let pw = b"correct-horse-battery-staple";

    // Create fresh vault with nested missing parent directory.
    let created = open_or_create_vault_with_passphrase(&vp, pw)
        .expect("create vault with valid passphrase");
    assert_eq!(created.backend, MasterKeyBackend::Argon2idPassphrase);
    assert_eq!(created.kdf, KdfParams::production());
    assert!(created.public_index.passkeys.is_empty());
    assert!(created.public_index.ssh_keys.is_empty());
    let created_salt = created.salt;
    drop(created);

    // Parent dir must be locked to 0o700 and vault file to 0o600.
    let dir_mode = fs::metadata(&parent_dir)
        .expect("stat vault parent")
        .permissions()
        .mode()
        & 0o777;
    let file_mode = fs::metadata(&vp)
        .expect("stat vault file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    assert_eq!(file_mode, 0o600);

    let orig_bytes = fs::read(&vp).expect("read persisted vault");

    // Reopening with the same passphrase yields the exact same vault metadata and salt.
    let reopened = open_or_create_vault_with_passphrase(&vp, pw).expect("reopen vault");
    assert_eq!(reopened.salt, created_salt);
    assert_eq!(reopened.backend, MasterKeyBackend::Argon2idPassphrase);
    drop(reopened);

    // Wrong passphrase must fail without modifying the vault on disk.
    assert!(open_or_create_vault_with_passphrase(&vp, b"wrong-passphrase").is_err());
    assert_eq!(fs::read(&vp).expect("verify untouched after wrong pw"), orig_bytes);

    // Symlink pointing to the valid vault must still be refused.
    let link_vp = tmp.path().join("alias.ndvault");
    symlink(&vp, &link_vp).expect("create symlink to valid vault");
    assert!(open_or_create_vault_with_passphrase(&link_vp, pw).is_err());

    // Tampering cleartext public_index must fail AEAD verification (AAD binding).
    let mut env: PasskeyVaultEnvelope =
        serde_json::from_slice(&orig_bytes).expect("parse persisted vault envelope");
    env.public_index.passkeys.push(PasskeyPublicRecord {
        credential_id_b64: "AAAA".to_string(),
        rp_id: "evil.example".to_string(),
        rp_name: "Evil".to_string(),
        user_id_b64: "BBBB".to_string(),
        user_name: "attacker".to_string(),
        user_display_name: "Attacker".to_string(),
        algorithm: PasskeyAlgorithm::Es256,
        cose_public_key_b64: "CCCC".to_string(),
        sign_count: 1,
        created_at_ms: 0,
        last_used_at_ms: None,
    });
    let tampered = serde_json::to_vec(&env).expect("serialize tampered envelope");
    fs::write(&vp, &tampered).expect("write tampered vault");
    assert!(open_or_create_vault_with_passphrase(&vp, pw).is_err());
}
