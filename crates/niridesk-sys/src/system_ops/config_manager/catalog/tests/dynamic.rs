//! Dynamic /etc scans use temporary fixtures. Prove entry caps, identity
//! deduplication and read-only policy without inspecting the host.

use super::*;

#[test]
fn catalog_discovers_all_four_dynamic_etc_dirs_and_deduplicates_static_entries() {
    let fx = TempCatalogFixture::new("four-dirs");
    let specs: [DynamicExpect<'_>; 4] = [
        (
            "sysctl.d/50-tuning.conf",
            "etc.sysctl.50-tuning.conf",
            ConfigSyntaxKind::IniOrConf,
            "内核参数 50-tuning.conf",
            "Sysctl Config: 50-tuning.conf",
        ),
        (
            "tmpfiles.d/50-app@1.conf",
            "etc.tmpfiles.50-app@1.conf",
            ConfigSyntaxKind::IniOrConf,
            "临时文件规则 50-app@1.conf",
            "Tmpfiles Rule: 50-app@1.conf",
        ),
        (
            "modprobe.d/50-driver.conf",
            "etc.modprobe.50-driver.conf",
            ConfigSyntaxKind::IniOrConf,
            "内核模块配置 50-driver.conf",
            "Modprobe Config: 50-driver.conf",
        ),
        (
            "udev/rules.d/60-seat@1.rules",
            "etc.udev.60-seat@1.rules",
            ConfigSyntaxKind::PlainText,
            "设备规则 60-seat@1.rules",
            "Udev Rule: 60-seat@1.rules",
        ),
    ];
    for (rel, _, _, _, _) in specs {
        fx.write_file(&fx.etc_dir.join(rel), "# ok\n");
    }
    // Static collisions must flip `exists = true` without adding duplicate dynamic entries.
    fx.write_file(
        &fx.etc_dir.join("sysctl.d/99-niridesk-studio.conf"),
        "k=1\n",
    );
    fx.write_file(
        &fx.etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"),
        "k=1\n",
    );
    fx.write_file(
        &fx.etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
        "k=1\n",
    );

    let cat = fx.manager().catalog();

    for (_, id, syntax, title_zh, title_en) in specs {
        let entry = find_entry(&cat, id).unwrap_or_else(|| panic!("missing dynamic {id}"));
        assert_eq!(entry.category, ConfigCategory::ReadOnlySystemEtc);
        assert_eq!(entry.syntax, syntax);
        assert!(entry.read_only);
        assert!(!entry.requires_polkit);
        assert!(entry.exists);
        assert_eq!(entry.title_zh, title_zh);
        assert_eq!(entry.title_en, title_en);
    }

    assert!(find_entry(&cat, "etc.sysctl_studio").unwrap().exists);
    assert!(find_entry(&cat, "etc.sysctl.99-niridesk-studio.conf").is_none());
    assert!(find_entry(&cat, "etc.thp_madvise").unwrap().exists);
    assert!(find_entry(&cat, "etc.tmpfiles.99-niridesk-thp-madvise.conf").is_none());
    assert!(
        find_entry(&cat, "etc.modprobe_blacklist_niridesk")
            .unwrap()
            .exists
    );
    assert!(find_entry(&cat, "etc.modprobe.99-niridesk-blacklist.conf").is_none());
}

#[test]
fn catalog_filters_bad_extensions_unsafe_names_non_utf8_sensitive_and_dirs() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fx = TempCatalogFixture::new("filter");
    let sysctl = fx.etc_dir.join("sysctl.d");
    let udev = fx.etc_dir.join("udev/rules.d");
    fs::create_dir_all(&sysctl).unwrap();
    fs::create_dir_all(&udev).unwrap();

    for bad in [
        "a.txt",
        "b.conf.bak",
        "c.conf.pacnew",
        "d.rules",
        "f.CONF",
        ".hidden.conf",
        "has space.conf",
        "bad$name.conf",
        "semi;colon.conf",
        "doas.conf",
        "wpa_supplicant.conf",
        "wpa_supplicant-wlan0.conf",
        "id_rsa.conf",
    ] {
        fs::write(sysctl.join(bad), "k = 1\n").unwrap();
    }
    fs::write(udev.join("wrong.conf"), "k = 1\n").unwrap();
    fs::write(udev.join("upper.RULES"), "k = 1\n").unwrap();
    fs::create_dir_all(sysctl.join("subdir.conf")).unwrap();
    symlink(sysctl.join("missing.conf"), sysctl.join("dangling.conf")).unwrap();
    fs::write(
        sysctl.join(OsString::from_vec(b"bad-\xff.conf".to_vec())),
        "k = 1\n",
    )
    .unwrap();

    // Control entry with every allowed filename character class (`alnum`, `-`, `_`, `.`, `@`).
    fs::write(sysctl.join("10-a_b-c@d.conf"), "k = 1\n").unwrap();

    let dynamic_ids: Vec<String> = fx
        .manager()
        .catalog()
        .into_iter()
        .filter(|e| e.id.starts_with("etc.sysctl.") || e.id.starts_with("etc.udev."))
        .map(|e| e.id)
        .collect();

    assert_eq!(dynamic_ids, vec!["etc.sysctl.10-a_b-c@d.conf"]);
}

#[test]
fn catalog_rejects_sibling_prefix_escape_and_deduplicates_in_etc_aliases() {
    let fx = TempCatalogFixture::new("prefix-alias");
    let etc_sibling = fx.root.path().join("etc2");
    let sysctl = fx.etc_dir.join("sysctl.d");
    let udev = fx.etc_dir.join("udev/rules.d");
    let systemd_sys = fx.etc_dir.join("systemd/system");

    fx.write_file(&etc_sibling.join("escape.conf"), "k = 1\n");
    fx.write_file(&fx.etc_dir.join("shadow"), "secret\n");
    fx.write_file(&systemd_sys.join("foo.conf"), "unit\n");
    let static_sysctl = sysctl.join("99-niridesk-studio.conf");
    let real_sysctl = sysctl.join("10-real.conf");
    fx.write_file(&static_sysctl, "vm.swappiness=10\n");
    fx.write_file(&real_sysctl, "vm.vfs_cache_pressure=50\n");
    fs::create_dir_all(&udev).unwrap();

    // Component-wise `starts_with` must reject `/.../etc2/escape.conf` even though it shares prefix `/.../etc`.
    symlink(
        etc_sibling.join("escape.conf"),
        sysctl.join("10-prefix-escape.conf"),
    )
    .unwrap();
    symlink(&static_sysctl, sysctl.join("20-static-alias.conf")).unwrap();
    symlink(fx.etc_dir.join("shadow"), sysctl.join("30-sensitive.conf")).unwrap();
    symlink(systemd_sys.join("foo.conf"), sysctl.join("40-systemd.conf")).unwrap();
    // Cross-subdir symlink pointing to an already-discovered canonical file must be deduplicated.
    symlink(&real_sysctl, udev.join("50-cross-alias.rules")).unwrap();
    // Drop-in dir symlinked to `systemd/system` must be skipped entirely.
    symlink(&systemd_sys, fx.etc_dir.join("modprobe.d")).unwrap();

    let cat = fx.manager().catalog();
    let dynamic_ids: Vec<&str> = cat
        .iter()
        .filter(|e| {
            e.id.starts_with("etc.sysctl.")
                || e.id.starts_with("etc.udev.")
                || e.id.starts_with("etc.modprobe.")
        })
        .map(|e| e.id.as_str())
        .collect();

    assert_eq!(dynamic_ids, vec!["etc.sysctl.10-real.conf"]);
}

#[test]
fn catalog_caps_independently_per_directory_and_bounds_oversized_scan() {
    let fx = TempCatalogFixture::new("multi-cap");
    let sysctl = fx.etc_dir.join("sysctl.d");
    let udev = fx.etc_dir.join("udev/rules.d");
    fs::create_dir_all(&sysctl).unwrap();
    fs::create_dir_all(&udev).unwrap();

    // Write in reverse lexicographic order above `MAX_DYNAMIC_ETC_SCAN_ITEMS` for sysctl.d.
    for idx in (0..(MAX_DYNAMIC_ETC_SCAN_ITEMS + 10)).rev() {
        fs::write(sysctl.join(format!("{idx:04}-rule.conf")), "k = 1\n").unwrap();
    }
    for idx in (0..(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR + 4)).rev() {
        fs::write(udev.join(format!("{idx:03}-dev.rules")), "k = 1\n").unwrap();
    }

    let cat = fx.manager().catalog();
    let sysctl_ids: Vec<&str> = cat
        .iter()
        .filter(|e| e.id.starts_with("etc.sysctl."))
        .map(|e| e.id.as_str())
        .collect();
    let udev_ids: Vec<&str> = cat
        .iter()
        .filter(|e| e.id.starts_with("etc.udev."))
        .map(|e| e.id.as_str())
        .collect();

    assert_eq!(sysctl_ids.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert!(sysctl_ids.windows(2).all(|w| w[0] < w[1]));

    assert_eq!(udev_ids.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert_eq!(udev_ids.first().copied(), Some("etc.udev.000-dev.rules"));
    assert_eq!(udev_ids.last().copied(), Some("etc.udev.127-dev.rules"));
}

#[test]
fn catalog_deduplicates_intra_dir_aliases_deterministically_before_cap() {
    let fx = TempCatalogFixture::new("intra-alias");
    let sysctl = fx.etc_dir.join("sysctl.d");
    fs::create_dir_all(&sysctl).unwrap();

    // Real target sorts last; two aliases sort first and must collapse to `000-alias-a.conf`
    // without consuming an extra slot out of `MAX_DYNAMIC_ETC_ENTRIES_PER_DIR`.
    let real_target = sysctl.join("199-real.conf");
    fs::write(&real_target, "vm.swappiness = 10\n").unwrap();
    for idx in (2..=MAX_DYNAMIC_ETC_ENTRIES_PER_DIR).rev() {
        fs::write(sysctl.join(format!("{idx:03}-rule.conf")), "k = 1\n").unwrap();
    }
    symlink(&real_target, sysctl.join("001-alias-b.conf")).unwrap();
    symlink(&real_target, sysctl.join("000-alias-a.conf")).unwrap();
    fs::write(sysctl.join("198-overflow.conf"), "k = 1\n").unwrap();

    let sysctl_ids: Vec<String> = fx
        .manager()
        .catalog()
        .into_iter()
        .filter(|e| e.id.starts_with("etc.sysctl."))
        .map(|e| e.id)
        .collect();

    assert_eq!(sysctl_ids.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert!(sysctl_ids.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(
        sysctl_ids.first().map(String::as_str),
        Some("etc.sysctl.000-alias-a.conf")
    );
    assert_eq!(
        sysctl_ids.last().map(String::as_str),
        Some("etc.sysctl.128-rule.conf")
    );
    assert!(
        !sysctl_ids
            .iter()
            .any(|id| id == "etc.sysctl.001-alias-b.conf")
    );
    assert!(!sysctl_ids.iter().any(|id| id == "etc.sysctl.199-real.conf"));
    assert!(
        !sysctl_ids
            .iter()
            .any(|id| id == "etc.sysctl.198-overflow.conf")
    );
}

#[test]
fn bounded_dropin_top_k_handles_eviction_reentry_and_limit_zero() {
    let mut zero = BoundedDropinTopK::new(0);
    assert!(!zero.can_accept("00.conf"));
    zero.insert(
        "00.conf".into(),
        PathBuf::from("00.conf"),
        PathBuf::from("c0"),
    );
    assert_eq!(zero.into_sorted().count(), 0);

    let mut top = BoundedDropinTopK::new(2);
    // Initial insert and eviction of canon `x` by `b`.
    top.insert(
        "c.conf".into(),
        PathBuf::from("p-c"),
        PathBuf::from("canon-x"),
    );
    top.insert(
        "a.conf".into(),
        PathBuf::from("p-a"),
        PathBuf::from("canon-y"),
    );
    top.insert(
        "b.conf".into(),
        PathBuf::from("p-b"),
        PathBuf::from("canon-z"),
    );
    // Larger alias for already-tracked canon `y` and duplicate fname must be ignored.
    top.insert(
        "d.conf".into(),
        PathBuf::from("p-d"),
        PathBuf::from("canon-y"),
    );
    top.insert(
        "a.conf".into(),
        PathBuf::from("p-a2"),
        PathBuf::from("canon-w"),
    );
    // Smaller alias for previously evicted canon `x` re-enters and evicts `b`.
    top.insert(
        "0.conf".into(),
        PathBuf::from("p-0"),
        PathBuf::from("canon-x"),
    );
    // Smaller alias for already-tracked canon `y` replaces `a` in place.
    top.insert(
        "1.conf".into(),
        PathBuf::from("p-1"),
        PathBuf::from("canon-y"),
    );
    // Rejected candidate after full replacement.
    assert!(!top.can_accept("2.conf"));
    top.insert(
        "2.conf".into(),
        PathBuf::from("p-2"),
        PathBuf::from("canon-z"),
    );

    // ASCII order: "0.conf" < "1.conf" < "a.conf" < "b.conf" < "c.conf".
    let got: Vec<(String, PathBuf, PathBuf)> = top.into_sorted().collect();
    assert_eq!(
        got,
        vec![
            (
                "0.conf".into(),
                PathBuf::from("p-0"),
                PathBuf::from("canon-x")
            ),
            (
                "1.conf".into(),
                PathBuf::from("p-1"),
                PathBuf::from("canon-y")
            ),
        ]
    );
}
