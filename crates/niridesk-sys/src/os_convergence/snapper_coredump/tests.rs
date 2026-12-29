//! Synthetic CLI output only. No reads from /etc, Btrfs, the system bus,
//! user records, journals or a running Snapper instance.
use super::*;
use niridesk_config::SystemTarget;
fn cfg(path: &str) -> SnapperConfig {
    SnapperConfig {
        name: "root".into(),
        subvolume: path.into(),
    }
}

#[test]
fn inventory_binds_exactly_one_named_volume_and_excludes_current() {
    let raw =
        r#"{"configs":[{"config":"data","subvolume":"/home"},{"config":"main","subvolume":"/"}]}"#;
    let configs = probe::configs(raw).unwrap();
    assert_eq!((configs[0].name(), configs[0].subvolume()), ("main", "/"));
    let valid = r#"{"main":[{"subvolume":"/","number":0,"type":"single","date":""},
       {"subvolume":"/","number":42,"type":"pre","date":"2026-01-01","description":"one, \"two\"\n\u202ethree"},
       {"subvolume":"/","number":43,"type":"post","date":"2026-01-02","pre-number":42}]}"#;
    let rows = probe::snapshots(valid, &configs[0]).unwrap();
    assert_eq!(
        (rows.len(), rows[0].id(), rows[1].id(), rows[1].kind()),
        (2, 43, 42, "pre")
    );
    assert_eq!(rows[1].description(), "one, \"two\" three");
    for broken in [
        valid.replace("\"/\"", "\"/home\""),
        valid.replace("43", "42"),
        valid.replace("main", "other"),
        valid.replace("42", "4294967296"),
        r#"{"main":[],"main":[]}"#.into(),
    ] {
        assert!(probe::snapshots(&broken, &configs[0]).is_err());
    }
    for bad in [
        raw.replace("main", "data"),
        raw.replace("main", "-c"),
        raw.replace("/home", "/../home"),
        raw.replace("main", " root"),
    ] {
        assert!(probe::configs(&bad).is_err());
    }
}

#[test]
fn status_never_trimmed_sanitized_or_upgraded_to_a_different_target() {
    let changes = probe::changes(
        "+..... /etc/foo.conf\nc..... /etc/hosts \nc..... /etc/hosts\ncp.... /etc/sudoers\n",
        &cfg("/"),
    )
    .unwrap();
    assert!(changes[0].managed_content());
    assert_eq!(changes[0].path(), "/etc/hosts");
    assert_eq!(changes[2].path(), "/etc/hosts ");
    assert!(changes[1..].iter().all(|r| !r.managed_content()));
    for invalid in [
        "c..... /etc//hosts\n",
        "c..... /etc/./hosts\n",
        "c..... /etc/hosts",
        "c..... /etc/hosts\nc..... /etc/hosts\n",
        "c..... /etc/\u{202e}hosts\n",
        "c..... /etc/hosts\r\n",
        "c..... /etc/hosts\nextra\n",
        "c..... /etc/../etc/hosts\n",
        "c..... /etc/hosts/\n",
        "c..... relative\n",
        "c.....  /etc/hosts\n",
        "...... /etc/hosts\n",
        "x..... /etc/hosts\n",
    ] {
        assert!(probe::changes(invalid, &cfg("/")).is_err(), "{invalid:?}");
    }
    assert!(probe::changes("c..... /etc/hosts\n", &cfg("/home")).is_err());
    assert!(probe::changes("c..... /home2/index\n", &cfg("/home")).is_err());
    assert_eq!(
        probe::changes("c..... /home/user/a b\n", &cfg("/home")).unwrap()[0].path(),
        "/home/user/a b"
    );
    for f in [
        "+.....", "-.....", "t.....", "cp....", ".p....", "c.u...", "c..g..", "c...x.", "c....a",
    ] {
        assert!(
            !probe::changes(&format!("{f} /etc/hosts\n"), &cfg("/")).unwrap()[0].managed_content()
        );
    }
}

#[test]
fn recovery_scope_never_expands_via_path_aliases_or_auth_files() {
    for path in [
        "/",
        "/etc/shadow",
        "/etc/./shadow",
        "/etc/passwd",
        "/etc/pam.d/system-login",
        "/etc/passwd-",
        "/etc/gshadow",
        "/etc/crypttab",
        "/boot/initramfs",
        "/etc/sudoers.d",
        "/etc/sudoers.d/x",
        "/etc//hosts",
        "/etc/hosts/",
        "/etc/hosts ",
        "/etc/../etc/hosts",
        "/etc/pacman.conf",
        "/home/user/.bashrc",
        "/etc/\u{202e}hosts",
    ] {
        assert!(restore::target(path).is_none());
    }
    assert_eq!(restore::target("/etc/hosts"), Some(SystemTarget::Hosts));
}

#[test]
fn reversible_review_requires_real_changes_and_an_entire_safe_preview() {
    let old = "[zram0]\nzram-size=ram/2\n";
    let new = "[zram0]\nzram-size=ram/3\n";
    let review = |a: &str, b: &str| restore::review(SystemTarget::ZramDropin, a, b);
    let forward = review(old, new).unwrap();
    let reverse = review(new, old).unwrap();
    assert!(forward.contains("-zram-size=ram/2") && reverse.contains("+zram-size=ram/2"));
    assert!(review(old, old).is_err());
    assert!(review(old, &new.replace('\n', "\r\n")).is_err());
    assert!(review(old, &new.replace("ram/3", "ram/0")).is_err());
    assert!(review(old, &format!("# {}\n{new}", "large".repeat(700))).is_err());
    assert!(matches!(
        review(old, &format!("# secret=hidden\n{new}")),
        Err(SnapshotIssue::Private)
    ));
    assert!(review(old, &format!("#\u{202e}evil\n{new}")).is_err());
    assert!(
        restore::review(
            SystemTarget::Hosts,
            "127.0.0.1 localhost\n",
            "127.0.0.1 replaced\n"
        )
        .is_err()
    );
}

// Based on Snapper 0.13.2 running against synthetic D-Bus objects. The
// standard JSON columns omit "read-only" and use null for empty userdata.
// Kernel evidence is mandatory for recovery even when the list is silent.
#[test]
fn snapper_default_columns_preserve_the_receipt_and_ignore_only_current() {
    let valid = r#"{"configs":[{"config":"os.main","subvolume":"/"},{"config":"aux","subvolume":"/demo"}]}"#;
    let configs = probe::configs(valid).unwrap();
    let token = "a".repeat(64);
    let raw = serde_json::json!({"os.main":[
        {"number":0, "type":"single", "date":"", "subvolume":"/", "userdata":null, "default":true, "active":true, "pre-number":null, "description":"current"},
        {"number":8, "type":"single", "date":"2026-05-01 12:30:00", "subvolume":"/", "userdata":{"nirideskid":token}, "description":"review"},
        {"number":9, "type":"pre", "date":"2026-05-01 12:31:00", "subvolume":"/", "userdata":null, "description":""},
        {"number":10, "type":"post", "date":"2026-05-01 12:31:00", "subvolume":"/", "userdata":null, "pre-number":9, "description":""}
    ]});
    let rows = probe::snapshots(&raw.to_string(), &configs[0]).unwrap();
    assert_eq!(rows.iter().map(|r| r.id()).collect::<Vec<_>>(), [10, 9, 8]);
    assert_eq!(rows[0].request, None);
    assert_eq!(rows[2].request.as_deref(), Some(token.as_str()));
    for kind in ["po\u{202e}st", "future", ""] {
        let mut wrong = raw.clone();
        wrong["os.main"][3]["type"] = kind.into();
        assert!(probe::snapshots(&wrong.to_string(), &configs[0]).is_err());
    }
    let changes = probe::changes(
        "c..... /etc/hosts\n+..... /etc/managed file\n-..... /etc/test\nt..... /tmp\n",
        &configs[0],
    )
    .unwrap();
    assert!(changes[0].managed_content());
    assert_eq!(changes[1].path(), "/etc/managed file");
    assert_eq!(changes.iter().filter(|c| c.managed_content()).count(), 1);
}

#[test]
fn never_truncate_the_configuration_list_into_an_apparently_unique_root() {
    let mut list: Vec<_> = (0..128)
        .map(
            |i| serde_json::json!({"config": format!("volume-{i}"),"subvolume":format!("/vol{i}")}),
        )
        .collect();
    list[0]["subvolume"] = "/".into();
    let parse = |rows: &[serde_json::Value]| {
        probe::upgrade_configs(&serde_json::json!({"configs":rows}).to_string(), None)
    };
    assert_eq!(parse(&list).unwrap().0.name(), "volume-0");
    list.push(serde_json::json!({"config":"another", "subvolume":"/"}));
    assert!(parse(&list).is_err());
    list.pop();
    for invalid in [
        "-bad",
        ".hidden",
        "a..b",
        "root.",
        " leading",
        "trailing ",
        "../root",
    ] {
        list[1]["config"] = invalid.into();
        assert!(parse(&list).is_err());
    }
}
