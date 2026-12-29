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
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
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

    let mut buffer = [0; 16];
    assert_eq!(buffer.len(), payload.len());
    assert_eq!(
        crate::read_exact_file_strict(&reg, &mut buffer)
            .unwrap()
            .len(),
        meta.len()
    );
    assert_eq!(&buffer, payload);
    for invalid in [&link, &base, &big] {
        assert!(crate::read_exact_file_strict(invalid, &mut buffer).is_err());
    }
    assert!(crate::read_exact_file_strict(&reg, &mut [0; 17]).is_err());
    assert!(crate::read_exact_file_strict(&reg, &mut [0; 15]).is_err());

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

#[test]
fn bounded_read_checks_zero_and_exact_limits_utf8_boundaries_and_symlink_modes() {
    let base = private_runtime_or_temp_dir("fs-safe-read-edges").unwrap();
    let empty = base.join("empty.txt");
    let one_byte = base.join("one.bin");
    let multibyte = base.join("euro.txt");
    let trunc_utf8 = base.join("trunc_utf8.bin");
    let lone_cont = base.join("lone_cont.bin");
    let big = base.join("big.txt");
    let link_big = base.join("link_big.txt");
    let link_utf8 = base.join("link_utf8.bin");
    let link_dir = base.join("link_dir");
    let link_dev_null = base.join("link_dev_null");
    let link_dangling = base.join("link_dangling");
    let missing = base.join("does_not_exist.txt");

    fs::write(&empty, b"").unwrap();
    fs::write(&one_byte, b"x").unwrap();
    fs::write(&multibyte, "é").unwrap(); // 2 UTF-8 bytes: [0xC3, 0xA9]
    fs::write(&trunc_utf8, [0xE2_u8, 0x82_u8]).unwrap(); // truncated 3-byte '€'
    fs::write(&lone_cont, [0x80_u8]).unwrap();
    fs::write(&big, vec![b'b'; 17]).unwrap();

    symlink(&big, &link_big).unwrap();
    symlink(&trunc_utf8, &link_utf8).unwrap();
    symlink(&base, &link_dir).unwrap();
    symlink(Path::new("/dev/null"), &link_dev_null).unwrap();
    symlink(base.join("missing-target"), &link_dangling).unwrap();

    // Zero-byte limit: empty file succeeds, 1-byte file fails with InvalidData.
    assert!(read_bytes_bounded_strict(&empty, 0, true).unwrap().is_empty());
    assert!(read_string_bounded_strict(&empty, 0, true).unwrap().is_empty());
    let (empty_meta, empty_text) = read_string_with_metadata_bounded_strict(&empty, 0, true).unwrap();
    assert_eq!(empty_meta.len(), 0);
    assert!(empty_text.is_empty());
    assert_eq!(
        read_bytes_bounded_strict(&one_byte, 0, true).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        read_string_bounded_strict(&one_byte, 0, true).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Exact byte limit vs limit + 1 on multibyte UTF-8.
    assert_eq!(read_string_bounded_strict(&multibyte, 2, true).unwrap(), "é");
    assert_eq!(
        read_string_bounded_strict(&multibyte, 1, true).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        read_string_with_metadata_bounded_strict(&big, 16, true).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(read_string_bounded_strict(&big, 17, true).unwrap().len(), 17);

    // Truncated / lone continuation UTF-8 succeeds as raw bytes but fails as UTF-8 string.
    assert_eq!(read_bytes_bounded_strict(&trunc_utf8, 8, true).unwrap(), [0xE2, 0x82]);
    assert_eq!(
        read_string_bounded_strict(&trunc_utf8, 8, true).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        read_string_with_metadata_bounded_strict(&lone_cont, 8, true).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Symlink handling: reject_symlink=true fails with PermissionDenied at open time;
    // reject_symlink=false follows link and still enforces regular-file, size, and UTF-8 checks.
    assert_eq!(
        read_bytes_bounded_strict(&link_utf8, 8, true).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        read_string_bounded_strict(&link_utf8, 8, false).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        read_bytes_bounded_strict(&link_big, 16, false).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    let (link_meta, link_text) = read_string_with_metadata_bounded_strict(&link_big, 17, false).unwrap();
    assert!(link_meta.is_file());
    assert_eq!(link_meta.len(), 17);
    assert_eq!(link_text.len(), 17);

    // Symlink to directory or /dev/null is rejected under both reject_symlink settings.
    for reject in [true, false] {
        assert_eq!(
            read_bytes_bounded_strict(&link_dir, 64, reject).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_string_bounded_strict(&link_dir, 64, reject).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_bytes_with_metadata_bounded_strict(&base, 64, reject).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_string_with_metadata_bounded_strict(&base, 64, reject).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_bytes_bounded_strict(&link_dev_null, 64, reject).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    // Dangling symlink: ELOOP -> PermissionDenied when rejected, NotFound when followed.
    assert_eq!(
        read_bytes_bounded_strict(&link_dangling, 64, true).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        read_bytes_bounded_strict(&link_dangling, 64, false).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        read_bytes_bounded_strict(&missing, 64, true).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn atomic_write_handles_inode_swap_empty_dangling_symlink_dir_target_and_special_names() {
    let base = private_runtime_or_temp_dir("fs-safe-atomic-edges").unwrap();
    let target = base.join("config with spaces & $ 'quote' %.conf");

    atomic_write_bytes_strict(&target, b"alpha", 0o600, true).unwrap();
    let meta1 = fs::symlink_metadata(&target).unwrap();
    assert_eq!(meta1.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&target).unwrap(), b"alpha");

    // Atomic rename must swap in a fresh inode rather than truncating in place.
    atomic_write_bytes_strict(&target, b"", 0o640, true).unwrap();
    let meta2 = fs::symlink_metadata(&target).unwrap();
    assert_ne!(meta1.ino(), meta2.ino());
    assert_eq!(meta2.permissions().mode() & 0o777, 0o640);
    assert!(fs::read(&target).unwrap().is_empty());

    // Tighten an existing wider mode back down to 0o600.
    atomic_write_bytes_strict(&target, b"secret", 0o600, true).unwrap();
    assert_eq!(fs::symlink_metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);

    // Reject dangling symlink when reject_symlink_target=true without creating the missing target.
    let missing_dest = base.join("should-not-exist");
    let dangling = base.join("dangling.conf");
    symlink(&missing_dest, &dangling).unwrap();
    let err = atomic_write_bytes_strict(&dangling, b"nope", 0o600, true).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(fs::symlink_metadata(&dangling).unwrap().file_type().is_symlink());
    assert!(!missing_dest.exists());

    // Replacing a dangling symlink with reject_symlink_target=false leaves target untouched.
    atomic_write_bytes_strict(&dangling, b"now-regular", 0o600, false).unwrap();
    assert!(!fs::symlink_metadata(&dangling).unwrap().file_type().is_symlink());
    assert_eq!(fs::symlink_metadata(&dangling).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&dangling).unwrap(), b"now-regular");
    assert!(!missing_dest.exists());

    // Renaming over an existing directory fails with EISDIR and cleans up the sibling temp file.
    let dir_target = base.join("existing-dir");
    fs::create_dir_all(&dir_target).unwrap();
    let dir_err = atomic_write_bytes_strict(&dir_target, b"data", 0o600, true).unwrap_err();
    assert_eq!(dir_err.raw_os_error(), Some(libc::EISDIR));
    assert!(dir_target.is_dir());

    for entry in fs::read_dir(&base).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.contains(".niridesk-tmp-"),
            "leftover atomic temp file found: {name}"
        );
    }

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn private_dir_helpers_handle_empty_trimmed_nested_loosened_and_collision_paths() {
    let root = private_runtime_or_temp_dir("").unwrap();
    assert!(root.is_absolute());
    let root_meta = fs::symlink_metadata(&root).unwrap();
    assert!(!root_meta.file_type().is_symlink());
    assert!(root_meta.is_dir());
    assert_eq!(root_meta.permissions().mode() & 0o777, 0o700);

    // Leading/trailing slashes trim cleanly and resolve to the exact same private subdir.
    let sub_a = private_runtime_or_temp_dir("fs-safe-trim-test").unwrap();
    let sub_b = private_runtime_or_temp_dir("/fs-safe-trim-test/").unwrap();
    assert_eq!(sub_a, sub_b);
    assert_eq!(private_runtime_or_temp_dir("///").unwrap(), root);

    // Loosened permissions are tightened back to 0o700 on subsequent calls.
    fs::set_permissions(&sub_a, fs::Permissions::from_mode(0o777)).unwrap();
    let _ = private_runtime_or_temp_dir("fs-safe-trim-test").unwrap();
    assert_eq!(fs::symlink_metadata(&sub_a).unwrap().permissions().mode() & 0o777, 0o700);

    // Nested private dirs are created with 0o700 at both parent and leaf levels.
    let nested = sub_a.join("level1/level2");
    ensure_owned_private_dir(&nested).unwrap();
    assert_eq!(
        fs::symlink_metadata(sub_a.join("level1")).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(fs::symlink_metadata(&nested).unwrap().permissions().mode() & 0o777, 0o700);

    // Dangling symlink is rejected with PermissionDenied.
    let dangling = sub_a.join("dangling-dir");
    symlink(sub_a.join("nonexistent-target"), &dangling).unwrap();
    assert_eq!(
        ensure_owned_private_dir(&dangling).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );

    // Traversal and NUL variants across boundary positions are rejected.
    for bad in ["../escape", "/../", "a/../b", "foo..bar", "a/\0b", "\0"] {
        assert_eq!(
            private_runtime_or_temp_dir(bad).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "expected InvalidInput for {bad:?}"
        );
    }

    // Existing regular file or symlink at subdir path fails closed.
    let file_sub = sub_a.join("file-slot");
    fs::write(&file_sub, b"x").unwrap();
    assert_eq!(
        private_runtime_or_temp_dir("fs-safe-trim-test/file-slot")
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    let sym_sub = sub_a.join("sym-slot");
    symlink(&nested, &sym_sub).unwrap();
    assert_eq!(
        private_runtime_or_temp_dir("fs-safe-trim-test/sym-slot")
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );

    let _ = fs::remove_dir_all(&sub_a);
}

#[test]
fn image_magic_handles_exact_headers_truncations_corruptions_and_mismatched_extensions() {
    let base = private_runtime_or_temp_dir("fs-safe-magic-ext").unwrap();

    // Exact minimum valid headers.
    let valid_cases: &[(&str, &[u8])] = &[
        ("misnamed.jpg", b"\x89PNG\r\n\x1a\n"),
        ("misnamed.png", b"\xFF\xD8\xFF"),
        ("misnamed.txt", b"RIFF\x00\x00\x00\x00WEBP"),
        ("exif.webp", b"\xFF\xD8\xFF\xE1\x00\x10Exif"),
        ("big-chunk.bin", b"RIFF\xFF\xEE\xDD\xCCWEBPtrailing"),
    ];
    for (name, content) in valid_cases {
        let p = base.join(name);
        fs::write(&p, content).unwrap();
        let bytes = read_bytes_bounded_strict(&p, 64, true).unwrap();
        assert!(has_valid_image_magic(&bytes), "expected valid magic for {name}");
    }

    // Truncated headers, single-byte corruptions, case mismatches, and spoofed extensions.
    let invalid_cases: &[(&str, &[u8])] = &[
        ("trunc-png.png", b"\x89PNG\r\n\x1a"),
        ("trunc-jpg-2.jpg", b"\xFF\xD8"),
        ("trunc-jpg-1.jpg", b"\xFF"),
        ("trunc-webp-11.webp", b"RIFF\x12\x34\x56\x78WEB"),
        ("trunc-webp-8.webp", b"RIFF\x12\x34\x56\x78"),
        ("trunc-webp-4.webp", b"RIFF"),
        ("empty.png", b""),
        ("bad-png-lead.png", b"\x88PNG\r\n\x1a\n"),
        ("bad-png-crlf.png", b"\x89PNG\n\x1a\n\x00"),
        ("bad-png-sub.png", b"\x89PNG\r\n\x1b\n"),
        ("bad-jpg-byte2.jpg", b"\xFF\xD8\xFE"),
        ("lower-riff.webp", b"riff\x00\x00\x00\x00WEBP"),
        ("lower-webp.webp", b"RIFF\x00\x00\x00\x00webp"),
        ("avi.webp", b"RIFF\x00\x00\x00\x00AVI "),
        ("gif.png", b"GIF89a\x01\x00\x01\x00"),
        ("bmp.jpg", b"BM\x36\x00\x00\x00"),
        ("svg.webp", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
        ("elf.png", b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00"),
        ("pdf.jpg", b"%PDF-1.7\n"),
    ];
    for (name, content) in invalid_cases {
        let p = base.join(name);
        fs::write(&p, content).unwrap();
        let bytes = read_bytes_bounded_strict(&p, 64, true).unwrap();
        assert!(!has_valid_image_magic(&bytes), "expected invalid magic for {name}");
    }

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn guarded_publication_cleans_temporary_files_and_preserves_late_creators() {
    let dir = crate::sockets::SocketWorkspace::new().unwrap();
    let path = dir.path().join("rules");
    let result = super::atomic_write_after_check(&path,b"candidate",0o600,true,true,|| {
        fs::write(&path,"created elsewhere")
    });
    assert_eq!(result.unwrap_err().kind(),io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(&path).unwrap(),"created elsewhere");

    let failed = super::atomic_write_after_check(&path,b"replacement",0o600,true,false,|| {
        Err(io::Error::other("rejected before publication"))
    });
    assert!(failed.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(),"created elsewhere");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(),1);
}
