//! Offline module policy fixtures. These exercise both directions of the
//! privileged validator and the card's single-row edits, never host /etc.

use super::{ModulePolicy::*, *};

#[test]
fn both_policies_allow_creation_and_undo_only_for_their_own_grammar() {
    let load = "# Managed by NiriDesk Studio\n; ok\nntsync\ntcp_bbr";
    let block = "# Managed by NiriDesk Studio\nblacklist pcspkr\n";
    for (f, good, bad) in [
        (validate_load as fn(_, _) -> _, load, block),
        (validate_blacklist, block, load),
    ] {
        assert!(f(None, Some(good)).is_ok());
        assert!(f(Some(good), None).is_ok());
        assert!(f(Some(""), Some(good)).is_ok());
        assert!(f(Some(good), Some("")).is_ok());
        assert!(f(Some(good), Some(bad)).is_err());
        assert!(f(Some(bad), Some(good)).is_err());
        assert!(f(None, None).is_err());
    }
}

#[test]
fn no_shell_directives_aliases_escaped_lines_or_hidden_targets_even_in_undo() {
    for text in [
        "install foo /bin/true",
        "remove foo /bin/false",
        "alias pcspkr foo",
        "options foo force=1",
        "softdep foo pre: bar",
        "weakdep foo bar",
        "mask nvme",
        "include /etc/modules",
        "foo /bin/sh",
        "blacklist foo bar",
        "blacklist -a",
        "blacklist x#comment",
        "blacklist pcspkr\r\n",
        "x # trailing comment",
        "x; comment",
        "foo\\\nbar",
        "# note\\\nfoo",
        "# note\\",
        "#a\0b",
        "#a\rb",
        "#\u{202e}x",
        "foo\u{200b}",
        "foo.ko",
        "../foo",
        "$name",
        "foo*",
        "--version",
        "x\u{a0}",
        "blacklist foo\\",
    ] {
        for f in [validate_load, validate_blacklist] {
            assert!(f(None, Some(text)).is_err(), "write {text:?}");
            assert!(f(Some(text), None).is_err(), "undo {text:?}");
            assert!(f(Some(text), Some("")).is_err(), "erase {text:?}");
        }
    }
    for policy in [Load, Blacklist] {
        assert!(
            policy
                .patch("install foo /bin/true\n", "snd", true)
                .is_err()
        );
        assert!(policy.patch("", "foo\ninstall bar command", true).is_err());
    }
}

#[test]
fn single_edits_preserve_unrelated_manual_text_and_module_order() {
    let load = "  # 自定义\r\n; another comment\r\n\r\n\tiTCO-wdt \r\nsnd";
    let changed = Load.patch(load, "tcp_bbr", true).unwrap();
    assert_eq!(changed, format!("{load}\r\ntcp_bbr"));
    assert_eq!(
        Load.patch(load, "iTCO_wdt", false).unwrap(),
        "  # 自定义\r\n; another comment\r\n\r\nsnd"
    );
    assert!(Load.patch(load, "itco_wdt", false).is_err());
    assert!(Load.patch(load, "iTCO_wdt", true).is_err());

    let block = "# own notes\r\n\tblacklist\tpcspkr # keep me\n\nblacklist iTCO_wdt";
    assert_eq!(
        Blacklist.patch(block, "pcspkr", false).unwrap(),
        "# own notes\r\n# keep me\n\nblacklist iTCO_wdt"
    );
    assert_eq!(
        Blacklist.patch(block, "snd", true).unwrap(),
        format!("{block}\nblacklist snd")
    );
    assert_eq!(Blacklist.patch("", "snd", true).unwrap(), "blacklist snd\n");
    assert_eq!(Load.patch("foo\n", "foo", false).unwrap(), "");
}

#[test]
fn module_identity_is_case_sensitive_but_critical_guards_are_conservative() {
    assert!(same_module("foo-bar", "foo_bar"));
    assert!(!same_module("Foo-bar", "foo_bar"));
    assert!(Load.entries("foo-bar\nfoo_bar").is_err());
    assert!(
        Blacklist
            .entries("blacklist foo-bar\nblacklist foo_bar")
            .is_err()
    );
    assert_eq!(Load.entries("Test\ntest").unwrap(), ["Test", "test"]);
    for &critical in CRITICAL_PROTECTED_MODULES {
        let alias = critical.to_ascii_uppercase().replace('_', "-");
        assert!(Load.validate(&alias).is_ok());
        assert!(Blacklist.validate(&alias).is_err());
        assert!(validate_blacklist(None, Some(&format!("blacklist {alias}"))).is_err());
    }
    assert!(Blacklist.validate("nvme_test").is_ok());
}

#[test]
fn limits_fail_closed_instead_of_returning_a_truncated_view() {
    assert!(validate_name(&"a".repeat(55)).is_ok());
    assert!(validate_name(&"a".repeat(56)).is_err());
    let full: String = (0..MAX_CONFIGURED_MODULES)
        .map(|i| format!("mod_{i}\n"))
        .collect();
    assert_eq!(Load.entries(&full).unwrap().len(), MAX_CONFIGURED_MODULES);
    assert!(Load.patch(&full, "extra", true).is_err());
    let size_limit = "#".repeat(MAX_DROPIN_BYTES);
    assert!(Load.entries(&size_limit).is_ok());
    assert!(Load.patch(&size_limit, "extra", true).is_err());
    assert!(Blacklist.entries(&(size_limit + "\n")).is_err());
}

#[test]
fn new_blacklist_rules_require_complete_runtime_and_no_occupants() {
    let before = Some("blacklist known\n");
    let after = Some("blacklist known\nblacklist new-driver\n");
    let previous = "known 4096 2 user, Live 0x0\n";
    let free = format!("{previous}new_driver 8192 0 - Live 0x0000 (OE)\n");
    assert!(validate_live(before, after, Some(&free)).is_ok());
    assert!(validate_live(before, after, Some(previous)).is_ok());
    assert!(validate_live(before, after, None).is_err());
    assert!(validate_live(after, before, None).is_ok());
    assert!(validate_live(after, None, None).is_ok());
    for usage in [
        "1 - Live",
        "0 dep, Live",
        "- - Live",
        "0 [permanent], Live",
        "-1 - Unloading",
        "0 - Loading",
    ] {
        let listed = format!("new_driver 8192 {usage} 0x0\n");
        assert!(
            validate_live(before, after, Some(&listed)).is_err(),
            "{usage}"
        );
    }
    for bad in [
        "",
        "malformed\n",
        "foo NaN 0 - Live 0x0\n",
        "foo 1 0 - Live 0x0",
        "foo 1 0 - Live 0x0\nfoo 2 0 - Live 0x0\n",
        "bad\u{202e} 0 0 - Live 0x0\n",
        "foo 1 n/a - Live 0x0\n",
        "foo 1 0 - Live 0x0\njunk\n",
    ] {
        assert!(validate_live(before, after, Some(bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn peer_conflicts_do_not_block_removal_or_unrelated_edits() {
    let load = Some("foo-mod\n");
    let block = Some("blacklist foo_mod\n");
    assert!(validate_peer(Load, None, load, block).is_err());
    assert!(validate_peer(Blacklist, None, block, load).is_err());
    assert!(validate_peer(Blacklist, block, None, load).is_ok());
    assert!(validate_peer(Load, load, Some("foo_mod\npcspkr\n"), block).is_ok());
    assert!(validate_peer(Load, None, load, Some("install x command")).is_err());
    assert!(validate_peer(Load, load, None, Some("install x command")).is_ok());
}
