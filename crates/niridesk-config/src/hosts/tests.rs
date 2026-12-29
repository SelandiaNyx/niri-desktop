//! Bidirectional and malformed-input tests. Only in-memory hosts samples.
//! No real NSS queries, system files, commands, authorization or network.

use super::*;

fn row(ip: &str, names: &str) -> Entry {
    Entry {
        ip: ip.to_owned(),
        hostnames: hostnames(names).unwrap(),
        comment: None,
    }
}

fn pair(a: &str, b: &str, ok: bool) {
    assert_eq!(
        validate_change(Some(a), Some(b)).is_ok(),
        ok,
        "{a:?} => {b:?}"
    );
    assert_eq!(
        validate_change(Some(b), Some(a)).is_ok(),
        ok,
        "{b:?} => {a:?}"
    );
}

#[test]
fn exact_roundtrip_for_newline_styles_termination_and_dual_stack() {
    let dual = [
        row("192.0.2.1", "demo.test v4.test"),
        row("2001:db8::1", "demo.test v6.test"),
    ];
    for original in [
        "",
        " \t ",
        "# lone",
        "127.0.0.1 localhost",
        "127.0.0.1 localhost\n",
        "# 注释\n\n",
        "::1 localhost\r\n\r\n",
        "::1 localhost\r\n# keep",
    ] {
        let patched = patch(original, &dual).unwrap();
        pair(original, &patched, true);
        assert_eq!(patched.ends_with('\n'), original.ends_with('\n'));
        if original.contains("\r\n") {
            assert!(!patched.replace("\r\n", "").contains('\n'));
        }
        assert_eq!(inspect(&patched).unwrap().entries, dual);
        assert_eq!(patch(&patched, &dual).unwrap(), patched);
        assert_eq!(patch(&patched, &[]).unwrap(), original);
    }
}

#[test]
fn editing_inside_preserves_bytes_around_and_within_the_block() {
    let old = format!(
        "# head\r\n\r\n{BEGIN}\r\n# 注释\r\n2001:db8:0:0::1\tFoo.Test\talias.test # a\r\n192.0.2.4 dev.test\r\n{END}\r\n\r\n# tail"
    );
    let mut target = inspect(&old).unwrap().entries;
    target[1].ip = "192.0.2.5".into();
    let changed = patch(&old, &target).unwrap();
    assert_eq!(changed, old.replace("192.0.2.4", "192.0.2.5"));
    pair(&old, &changed, true);
    let cleared = patch(&old, &[]).unwrap();
    assert_eq!(
        cleared,
        format!("# head\r\n\r\n{BEGIN}\r\n# 注释\r\n{END}\r\n\r\n# tail")
    );
    assert_eq!(patch(&cleared, &[]).unwrap(), cleared);
    pair(&old, &cleared, true);
    let no_newline = format!("# keep\n{BEGIN}\n192.0.2.4 one.test\n{END}");
    let updated = patch(&no_newline, &target).unwrap();
    assert!(updated.ends_with(END));
    pair(&no_newline, &updated, true);
    assert_eq!(patch(&no_newline, &[]).unwrap(), "# keep\n");
}

#[test]
fn forbids_main_file_creation_deletion_movement_and_outside_edits() {
    assert!(validate_change(None, Some("")).is_err());
    assert!(validate_change(Some(""), None).is_err());
    assert!(validate_change(None, None).is_err());
    let base = "192.0.2.1 host.test\n\n";
    let block = format!("{BEGIN}\n192.0.2.5 x.test\n{END}\n");
    let old = format!("{base}{block}# tail");
    pair(&old, &old, true);
    pair(base, &format!("{base}{block}"), true);
    pair(base, &format!("{base}\n{block}"), false);
    pair(&old, &format!("{block}{base}# tail"), false);
    pair(&old, &old.replace("tail", "edited"), false);
    pair(&old, &old.replace("host.test", "changed.test"), false);
    pair(&old, &old.replace('\n', "\r\n"), false);
    pair(base, "192.0.2.1 host.test\n", false);
    pair(base, &format!("{base}192.0.2.2 outside.test\n"), false);
}

#[test]
fn protected_names_include_all_external_aliases_and_root_dot_variants() {
    let external = "192.0.2.1 alpha.test Alias.TEST. # note\n2001:db8::1 v6.test\n";
    for name in [
        "alias.test",
        "alpha.TEST.",
        "v6.test",
        "localhost",
        "LOCALHOST.",
        "a.localhost.",
        "ip6-loopback",
        "localhost.localdomain",
        "localhost6.localdomain6",
    ] {
        let entry = row("192.0.2.9", &format!("foo.test {name}"));
        assert_eq!(
            patch(external, &[entry]),
            Err(CONFLICT.to_owned()),
            "{name}"
        );
        let raw = format!("{external}{BEGIN}\n192.0.2.9 foo.test {name}\n{END}\n");
        pair(external, &raw, false);
    }
    let old = format!("{external}{BEGIN}\n2001:0db8::1\tALIAS.TEST.\n192.0.2.1 old.test\n{END}\n");
    let snapshot = inspect(&old).unwrap();
    assert_eq!(snapshot.protected, [true, false]);
    assert_eq!(snapshot.external_count, 2);
    assert!(snapshot.conflicts(&row("192.0.2.5", "foo.test ALIAS.test.")));
    let mut next = snapshot.entries;
    next[1] = row("192.0.2.3", "new.test");
    let updated = patch(&old, &next).unwrap();
    assert!(updated.contains("2001:0db8::1\tALIAS.TEST.\n"));
    pair(&old, &updated, true);
    pair(&old, &old.replace("2001:0db8::1", "192.0.2.100"), false);
    assert!(patch(&old, &next[1..]).is_err());
    assert!(patch(&old, &[]).is_err());
}

#[test]
fn ambiguous_markers_and_malformed_rows_never_get_silently_repaired() {
    let valid = row("192.0.2.2", "valid.test");
    for broken in [
        format!("{BEGIN}\n"),
        format!("{END}\n"),
        format!("{END}\n{BEGIN}"),
        format!("{BEGIN}\n{END}\n{BEGIN}\n{END}"),
        format!("{BEGIN}\n{BEGIN}\n{END}"),
        format!("{BEGIN}\n{END}\n{END}"),
        format!("{BEGIN}\ninvalid missing.test\n{END}"),
        format!("{BEGIN}\n192.0.2.1 bad_name good.test\n{END}"),
        format!("{BEGIN}\n192.0.2.1\n{END}"),
        format!("  {BEGIN}\n{END}\n"),
        "# beginning\n# begin NIRIDESK hosts".into(),
        "# begin\tNIRIDESK\u{00a0}hosts".into(),
        "＃ ＥＮＤ ＮＩＲＩＤＥＳＫ ＨＯＳＴＳ".into(),
        "# END NIRI\u{200b}DESK HOSTS".into(),
        "# BEGIN NIRIDESK HOSTS trailing".into(),
        "127.0.0.1 dev # BEGIN NIRIDESK HOSTS".into(),
        "# hidden\r192.0.2.4 example.test".into(),
        "# invalid\0".into(),
    ] {
        assert!(inspect(&broken).is_err(), "{broken:?}");
        assert!(
            patch(&broken, std::slice::from_ref(&valid)).is_err(),
            "{broken:?}"
        );
        pair("", &broken, false);
    }
}

#[test]
fn preserve_exact_empty_blocks_and_entry_limits() {
    let empty = format!("\n{BEGIN}\n{END}\n\n");
    assert_eq!(patch(&empty, &[]).unwrap(), empty);
    assert!(patch("a\n", &[]).is_ok());
    let note = Entry {
        comment: Some("# BEGIN NIRIDESK HOSTS".into()),
        ..row("192.0.2.1", "name.test")
    };
    assert!(patch("", &[note]).is_err());
    assert!(patch("", &vec![row("192.0.2.1", "name.test"); MAX_ENTRIES + 1]).is_err());
    assert!(validate_change(Some(&"#".repeat(MAX_BYTES + 1)), Some("")).is_err());
    for bad in [
        "foo..",
        "extra#text",
        "x\r",
        "x\n",
        "x\u{202e}",
        "x\u{a0}bad",
        "-bad",
    ] {
        assert!(hostnames(bad).is_err(), "{bad:?}");
    }
    assert_eq!(hostnames("A.Test. a.test b").unwrap(), ["A.Test.", "b"]);
}
