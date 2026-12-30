//! Greeter image validation uses temporary files and sparse size limits.
//! Never installs a wallpaper, reads a user's image or invokes a system tool.

use super::*;

#[test]
fn greeter_wallpaper_validation_covers_formats_magic_and_symlinks() {
    let tmp = PrivateStage::in_runtime("acct-greeter-wp").unwrap();

    let png = tmp.path().join("ok.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\n").expect("write minimal 8-byte png");
    let jpg = tmp.path().join("ok.JPG");
    fs::write(&jpg, b"\xff\xd8\xff").expect("write minimal 3-byte jpg");
    let jpeg = tmp.path().join("ok.JpEg");
    fs::write(&jpeg, b"\xff\xd8\xff\xe0\x00\x10JFIF").expect("write jpeg");
    let webp = tmp.path().join("ok.WeBp");
    fs::write(&webp, b"RIFF\x00\x00\x00\x00WEBP").expect("write minimal 12-byte webp");
    // Malicious-looking shell metacharacters in a regular filename must still work safely.
    let weird = tmp.path().join("my 'wall' & $100%.pNg");
    fs::write(&weird, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").expect("write weird-name png");

    for valid in [&png, &jpg, &jpeg, &webp, &weird] {
        let out = validate_greeter_wallpaper_source(valid).expect("valid image must pass");
        assert_eq!(out, *valid);
        assert_eq!(read_source(&out).unwrap(), fs::read(valid).unwrap());
    }

    // Symlink (live and dangling) must be rejected as PermissionDenied.
    let link = tmp.path().join("link.png");
    std::os::unix::fs::symlink(&png, &link).expect("create symlink");
    assert!(matches!(
        validate_greeter_wallpaper_source(&link),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let dangling = tmp.path().join("dangling.png");
    std::os::unix::fs::symlink(tmp.path().join("gone.png"), &dangling).expect("create dangling link");
    assert!(matches!(
        validate_greeter_wallpaper_source(&dangling),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Exact truncated magic-byte boundaries & wrong RIFF FourCC.
    for (name, bytes) in [
        ("short7.png", b"\x89PNG\r\n\x1a".as_slice()),
        ("short2.jpg", b"\xff\xd8".as_slice()),
        ("short11.webp", b"RIFF\x00\x00\x00\x00WEB".as_slice()),
        ("avi.webp", b"RIFF\x00\x00\x00\x00AVI ".as_slice()),
        ("spoofed.webp", b"not-a-real-webp-file".as_slice()),
        ("empty.jpg", b"".as_slice()),
    ] {
        let p = tmp.path().join(name);
        fs::write(&p, bytes).expect("write bad magic fixture");
        assert!(
            matches!(
                validate_greeter_wallpaper_source(&p),
                Err(SystemOpsError::Validation(_))
            ),
            "expected '{name}' to fail Validation"
        );
    }

    // Empty path, NUL byte, all 17 Bidi chars, all 65 C0/DEL/C1 control chars.
    assert!(validate_greeter_wallpaper_source(Path::new("")).is_err());
    let nul_path = Path::new(OsStr::from_bytes(b"bad\0name.png"));
    assert!(validate_greeter_wallpaper_source(nul_path).is_err());
    for ch in BIDI_AND_FORMAT_17 {
        let p = tmp.path().join(format!("bad{ch}.png"));
        assert!(
            validate_greeter_wallpaper_source(&p).is_err(),
            "expected wallpaper path with Bidi U+{:04X} to be rejected",
            ch as u32
        );
    }
    for ch in control_chars_65() {
        let p = tmp.path().join(format!("bad{ch}.png"));
        assert!(
            validate_greeter_wallpaper_source(&p).is_err(),
            "expected wallpaper path with control U+{:04X} to be rejected",
            ch as u32
        );
    }

    // Missing extension, unsupported extension, directory, missing file.
    let no_ext = tmp.path().join("noext");
    fs::write(&no_ext, b"\x89PNG\r\n\x1a\n").expect("write noext");
    assert!(validate_greeter_wallpaper_source(&no_ext).is_err());
    let bad_ext = tmp.path().join("bad.svg");
    fs::write(&bad_ext, b"<svg/>").expect("write svg");
    assert!(validate_greeter_wallpaper_source(&bad_ext).is_err());
    assert!(validate_greeter_wallpaper_source(tmp.path()).is_err());
    assert!(validate_greeter_wallpaper_source(&tmp.path().join("missing.png")).is_err());

    // Exact 128 MiB size boundary via sparse file (`set_len` allocates zero data blocks).
    let at_limit = tmp.path().join("at_limit.png");
    let mut f = fs::File::create(&at_limit).expect("create at_limit");
    std::io::Write::write_all(&mut f, b"\x89PNG\r\n\x1a\n").expect("write magic");
    f.set_len(MAX_GREETER_WALLPAPER_BYTES)
        .expect("set exact limit");
    assert!(validate_greeter_wallpaper_source(&at_limit).is_ok());

    let over_limit = tmp.path().join("over_limit.png");
    let f2 = fs::File::create(&over_limit).expect("create over_limit");
    f2.set_len(MAX_GREETER_WALLPAPER_BYTES + 1)
        .expect("set over limit");
    assert!(matches!(
        validate_greeter_wallpaper_source(&over_limit),
        Err(SystemOpsError::Validation(_))
    ));

    // Detected magic format must match the extension family (no cross-format spoofing).
    for (name, bytes) in [
        ("png_named.jpg", b"\x89PNG\r\n\x1a\n".as_slice()),
        ("png_named.jpeg", b"\x89PNG\r\n\x1a\n".as_slice()),
        ("png_named.webp", b"\x89PNG\r\n\x1a\n".as_slice()),
        ("jpg_named.png", b"\xff\xd8\xff\xe0\x00\x10JFIF".as_slice()),
        ("jpg_named.webp", b"\xff\xd8\xff\xe0\x00\x10JFIF".as_slice()),
        ("webp_named.png", b"RIFF\x00\x00\x00\x00WEBP".as_slice()),
        ("webp_named.jpg", b"RIFF\x00\x00\x00\x00WEBP".as_slice()),
        ("webp_named.jpeg", b"RIFF\x00\x00\x00\x00WEBP".as_slice()),
    ] {
        let mismatch = tmp.path().join(name);
        fs::write(&mismatch, bytes).expect("write mismatched image");
        assert!(
            matches!(
                validate_greeter_wallpaper_source(&mismatch),
                Err(SystemOpsError::Validation(_))
            ),
            "expected extension/magic mismatch '{name}' to fail Validation"
        );
    }

    assert_eq!(GREETD_CONFIG_PATH, "/etc/greetd/config.toml");
    assert_eq!(
        GREETER_BG_TARGET_PATH,
        "/etc/niridesk-greeter/wallpaper.bmp"
    );
}

#[test]
fn validate_opened_wallpaper_file_rechecks_fd_size_bounds() {
    use std::io::Write;
    let tmp = PrivateStage::in_runtime("acct-fd-size").unwrap();
    for (name, len, expect_ok) in [
        ("empty.png", 0_u64, false),
        ("exact.png", MAX_GREETER_WALLPAPER_BYTES, true),
        ("over.png", MAX_GREETER_WALLPAPER_BYTES + 1, false),
    ] {
        let p = tmp.path().join(name);
        let mut f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&p)
            .expect("create");
        if len > 0 {
            f.write_all(b"\x89PNG\r\n\x1a\n").expect("write png magic");
        }
        f.set_len(len).expect("set sparse len");
        let res = validate_greeter_wallpaper_source(&p);
        assert_eq!(res.is_ok(), expect_ok, "{name} len={len}: {res:?}");
        if !expect_ok {
            assert!(
                matches!(res, Err(SystemOpsError::Validation(m)) if m.contains("invalid size"))
            );
            assert!(
                matches!(read_source(&p), Err(SystemOpsError::Validation(m)) if m.contains("invalid size"))
            );
        }
    }
}

#[test]
fn greeter_sources_reject_ancestor_symlinks_and_aliases() {
    use std::os::unix::fs::symlink;
    let dir = PrivateStage::in_runtime("greeter-source").unwrap();
    let image = dir.path().join("source.jpg");
    std::fs::write(&image, b"\xff\xd8\xff").unwrap();
    symlink(dir.path(), dir.path().join("other")).unwrap();
    assert!(read_source(&dir.path().join("other/source.jpg")).is_err());
    std::fs::hard_link(&image, dir.path().join("alias.jpg")).unwrap();
    assert!(read_source(&image).is_err());
    assert!(read_source(Path::new("relative.jpg")).is_err());
    assert!(read_source(&dir.path().join("other/../source.jpg")).is_err());
}
