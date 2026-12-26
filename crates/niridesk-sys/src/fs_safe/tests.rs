//! Focused unit tests for `niridesk_sys::fs_safe` security invariants.
//!
//! - **What this file owns**: Deterministic, env-mutation-free tests covering `getpwuid_r`
//!   lookup, strict XDG resolution, `0o700` private dir hardening, traversal/symlink rejection,
//!   atomic writes (mode enforcement, replacement, nested parent creation, zero leftover temp
//!   files), TOCTOU-free bounded reads (exact limit, oversize, UTF-8, symlinks, dirs, `/dev/null`),
//!   and raster image magic validation.
//! - **Explicitly does NOT touch**: Host configuration or global process environment variables
//!   (all tests are parallel-safe and clean up their own private temp subdirectories).

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use super::{
    atomic_write_bytes_strict, current_username_trusted, ensure_owned_private_dir,
    has_valid_image_magic, lookup_effective_user_passwd, private_runtime_or_temp_dir,
    read_bytes_bounded_strict, read_bytes_with_metadata_bounded_strict, read_string_bounded_strict,
    read_string_with_metadata_bounded_strict, resolve_home_dir_trusted,
    resolve_xdg_dir_private_fallback, resolve_xdg_dir_strict,
};

#[test]
fn trusted_passwd_lookup_resolves_current_user() {
    let info = lookup_effective_user_passwd().expect("euid must exist in passwd");
    assert!(!info.username.is_empty());
    assert!(info.home_dir.is_absolute());
    assert_eq!(current_username_trusted().unwrap(), info.username);
    assert!(resolve_home_dir_trusted().unwrap().is_absolute());
}

#[test]
fn xdg_strict_and_private_fallback_return_absolute_paths() {
    let home = resolve_home_dir_trusted().unwrap();
    let strict = resolve_xdg_dir_strict("NIRIDESK_FS_SAFE_UNSET_ENV_KEY_TEST", ".config").unwrap();
    assert_eq!(strict, home.join(".config"));

    let fallback = resolve_xdg_dir_private_fallback(
        "NIRIDESK_FS_SAFE_UNSET_ENV_KEY_TEST",
        ".cache",
        "fs-safe-fallback-test",
    );
    assert!(fallback.is_absolute());
    assert_eq!(fallback, home.join(".cache"));
}

#[test]
fn atomic_write_sets_exact_mode_and_rejects_symlink_target() {
    let dir = private_runtime_or_temp_dir("fs-safe-unit").unwrap();
    let target = dir.join("secret.json");
    let _ = fs::remove_file(&target);
    atomic_write_bytes_strict(&target, br#"{"k":"v"}"#, 0o600, true).unwrap();
    let meta = fs::symlink_metadata(&target).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&target).unwrap(), br#"{"k":"v"}"#);

    let link = dir.join("secret-link.json");
    let _ = fs::remove_file(&link);
    symlink(&target, &link).unwrap();
    let err = atomic_write_bytes_strict(&link, b"bad", 0o600, true).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    let _ = fs::remove_file(&link);
    let _ = fs::remove_file(&target);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn atomic_write_replaces_existing_file_and_leaves_no_temp_siblings() {
    let dir = private_runtime_or_temp_dir("fs-safe-overwrite").unwrap();
    let target = dir.join("state.conf");
    let _ = fs::remove_file(&target);

    atomic_write_bytes_strict(&target, b"first", 0o644, true).unwrap();
    assert_eq!(fs::symlink_metadata(&target).unwrap().permissions().mode() & 0o777, 0o644);

    atomic_write_bytes_strict(&target, b"second-value", 0o600, true).unwrap();
    assert_eq!(fs::symlink_metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&target).unwrap(), b"second-value");

    let entries: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["state.conf"]);

    // When `reject_symlink_target` is false, rename atomically replaces the symlink entry itself
    // without overwriting the symlink's original target file.
    let link = dir.join("repoint.conf");
    let _ = fs::remove_file(&link);
    symlink(&target, &link).unwrap();
    atomic_write_bytes_strict(&link, b"replaced-link", 0o600, false).unwrap();
    assert!(!fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&link).unwrap(), b"replaced-link");
    assert_eq!(fs::read(&target).unwrap(), b"second-value");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn atomic_write_creates_missing_parent_directory() {
    let dir = private_runtime_or_temp_dir("fs-safe-nested").unwrap();
    let target = dir.join("a/b/c/item.bin");
    atomic_write_bytes_strict(&target, b"payload", 0o600, true).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"payload");
    assert_eq!(
        fs::symlink_metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn image_magic_accepts_png_jpeg_webp_and_rejects_spoofed_text() {
    assert!(has_valid_image_magic(b"\x89PNG\r\n\x1a\n\x00\x00\x00\r"));
    assert!(has_valid_image_magic(b"\xFF\xD8\xFF\xE0\x00\x10JFIF"));
    assert!(has_valid_image_magic(b"RIFF\x12\x34\x56\x78WEBP"));
    assert!(!has_valid_image_magic(b"#!/bin/sh\necho pwn\n"));
    assert!(!has_valid_image_magic(b"RIFF\x12\x34\x56\x78WAVE"));
    assert!(!has_valid_image_magic(b"\x89PNG"));
    assert!(!has_valid_image_magic(b"\xFF\xD8"));
    assert!(!has_valid_image_magic(b"RIFF\x00\x00\x00\x00WEB"));
    assert!(!has_valid_image_magic(b""));
}

#[test]
fn private_dir_rejects_symlink_and_regular_file_and_tightens_mode() {
    let base = private_runtime_or_temp_dir("fs-safe-symdir").unwrap();
    let real_dir = base.join("real");
    let link_dir = base.join("link");
    let regular = base.join("file.txt");
    let _ = fs::remove_file(&link_dir);
    let _ = fs::remove_file(&regular);
    let _ = fs::remove_dir_all(&real_dir);

    fs::create_dir_all(&real_dir).unwrap();
    fs::set_permissions(&real_dir, fs::Permissions::from_mode(0o755)).unwrap();
    ensure_owned_private_dir(&real_dir).unwrap();
    assert_eq!(
        fs::symlink_metadata(&real_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );

    symlink(&real_dir, &link_dir).unwrap();
    let err = ensure_owned_private_dir(&link_dir).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    fs::write(&regular, b"x").unwrap();
    let err = ensure_owned_private_dir(&regular).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    let _ = fs::remove_file(&link_dir);
    let _ = fs::remove_file(&regular);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn private_runtime_or_temp_dir_rejects_traversal_and_nul() {
    for bad in ["..", "safe/../escape", "bad\0name"] {
        let err = private_runtime_or_temp_dir(bad).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}

#[test]
fn bounded_read_handles_regular_symlink_oversize_dir_and_dev_null() {
    let base = private_runtime_or_temp_dir("fs-safe-read").unwrap();
    let reg = base.join("ok.txt");
    let link = base.join("link.txt");
    let exact = base.join("exact.txt");
    let big = base.join("big.txt");
    let bad_utf8 = base.join("bad_utf8.bin");
    let _ = fs::remove_file(&link);
    fs::write(&reg, "hello niridesk").unwrap();
    symlink(&reg, &link).unwrap();
    fs::write(&exact, vec![b'z'; 64]).unwrap();
    fs::write(&big, vec![b'a'; 65]).unwrap();
    fs::write(&bad_utf8, [0xFF_u8, 0xFE_u8]).unwrap();

    assert_eq!(
        read_bytes_bounded_strict(&reg, 64, true).unwrap(),
        b"hello niridesk"
    );
    assert_eq!(
        read_string_bounded_strict(&reg, 64, true).unwrap(),
        "hello niridesk"
    );
    assert_eq!(
        read_bytes_bounded_strict(&exact, 64, true).unwrap().len(),
        64
    );
    assert_eq!(
        read_bytes_bounded_strict(&link, 64, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        read_string_bounded_strict(&link, 64, false).unwrap(),
        "hello niridesk"
    );
    assert_eq!(
        read_bytes_bounded_strict(&big, 64, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        read_string_bounded_strict(&bad_utf8, 64, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        read_bytes_bounded_strict(&base, 64, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        read_bytes_bounded_strict(Path::new("/dev/null"), 64, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );

    let _ = fs::remove_file(&link);
    let _ = fs::remove_file(&reg);
    let _ = fs::remove_file(&exact);
    let _ = fs::remove_file(&big);
    let _ = fs::remove_file(&bad_utf8);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn bounded_read_with_metadata_returns_fstat_and_rejects_symlinks_and_oversize() {
    let base = private_runtime_or_temp_dir("fs-safe-read-meta").unwrap();
    let reg = base.join("project.json");
    let link = base.join("link.json");
    let big = base.join("big.json");
    let payload = br#"{"title":"meta"}"#;
    fs::write(&reg, payload).unwrap();
    symlink(&reg, &link).unwrap();
    fs::write(&big, vec![b'x'; 65]).unwrap();

    let (meta, bytes) = read_bytes_with_metadata_bounded_strict(&reg, 64, true).unwrap();
    assert!(meta.is_file());
    assert_eq!(meta.len(), payload.len() as u64);
    assert_eq!(bytes, payload);

    let (str_meta, text) = read_string_with_metadata_bounded_strict(&reg, 64, true).unwrap();
    assert_eq!(str_meta.len(), payload.len() as u64);
    assert_eq!(text, r#"{"title":"meta"}"#);

    assert_eq!(
        read_string_with_metadata_bounded_strict(&link, 64, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        read_bytes_with_metadata_bounded_strict(&big, 64, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );

    let _ = fs::remove_dir_all(&base);
}
