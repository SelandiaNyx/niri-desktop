//! Unit tests for `users_biometrics_locale` (`users_groups`, `fprintd_pam`, and
//! `locale_vconsole`).
//!
//! - **What this file owns**: Deterministic offline unit checks verifying
//!   `MANAGED_DESKTOP_GROUPS` invariants, local UID and group identity,
//!   group-membership Polkit argument guards, passive fingerprint evidence, lossless `KEY=VALUE` rendering/validation,
//!   and bounded/Bidi-safe `locale.conf` + `vconsole.conf` parsing.
//! - **Explicitly does NOT own**: Privileged Polkit execution or live `fprintd` D-Bus calls.
//! - **Safety invariants**: Strictly read-only / isolated temp-dir checks; never mutates `/etc`,
//!   uses zero hardcoded host paths, and never calls `env::set_var`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::system_ops::{PamRuleState, SystemOpsError};

use super::{
    FprintdPosture, MANAGED_DESKTOP_GROUPS, ManagedUserAccount, SystemLocaleConsole,
    read_system_locale_vconsole_in,
    render_kv_conf_lossless, save_system_locale_vconsole_via_polkit,
};

type KvUpdates<'a> = &'a [(&'a str, &'a str)];

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScopedTempDir(PathBuf);

impl ScopedTempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const fn const_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[test]
fn managed_desktop_groups_invariants_const() {
    const {
        assert!(!MANAGED_DESKTOP_GROUPS.is_empty());
        let mut has_wheel = false;
        let mut i = 0;
        while i < MANAGED_DESKTOP_GROUPS.len() {
            let g = MANAGED_DESKTOP_GROUPS[i];
            let gb = g.as_bytes();
            assert!(!gb.is_empty() && gb.len() <= 32);
            if const_str_eq(g, "wheel") {
                has_wheel = true;
            }
            let mut k = 0;
            while k < gb.len() {
                let b = gb[k];
                assert!(b.is_ascii_lowercase() || b.is_ascii_digit());
                k += 1;
            }
            let mut j = i + 1;
            while j < MANAGED_DESKTOP_GROUPS.len() {
                assert!(!const_str_eq(g, MANAGED_DESKTOP_GROUPS[j]));
                j += 1;
            }
            i += 1;
        }
        assert!(has_wheel);
    }
}

// Local account policy, identity and rollback tests are next to the
// implementation in users_groups/tests.rs. No host NSS calls are needed.

#[test]
fn render_kv_conf_lossless_preserves_structure_and_updates_duplicates() {
    let empty_updates: KvUpdates<'_> = &[];
    assert_eq!(render_kv_conf_lossless("", empty_updates).unwrap(), "\n");
    assert_eq!(
        render_kv_conf_lossless("# keep\nFOO=bar", empty_updates).unwrap(),
        "# keep\nFOO=bar\n"
    );

    let existing = "# header\n  # KEYMAP=fr\n\n  LANG  =  \"fr_FR.UTF-8\"\nLC_TIME=de_DE.UTF-8\nLANG=old\n";
    let updates: KvUpdates<'_> = &[("LANG", "zh_CN.UTF-8"), ("KEYMAP", "us")];
    let rendered = render_kv_conf_lossless(existing, updates).unwrap();
    assert_eq!(
        rendered,
        "# header\n  # KEYMAP=fr\n\nLANG=zh_CN.UTF-8\nLC_TIME=de_DE.UTF-8\nLANG=zh_CN.UTF-8\nKEYMAP=us\n"
    );

    let crlf = "# h\r\nKEYMAP=fr\r\n";
    assert_eq!(
        render_kv_conf_lossless(crlf, &[("KEYMAP", "dvorak-programmer")]).unwrap(),
        "# h\nKEYMAP=dvorak-programmer\n"
    );

    let max_key = "A".repeat(32);
    let max_val = "v".repeat(64);
    assert_eq!(
        render_kv_conf_lossless("", &[("_", "C")]).unwrap(),
        "_=C\n"
    );
    assert_eq!(
        render_kv_conf_lossless("", &[(max_key.as_str(), max_val.as_str())]).unwrap(),
        format!("{max_key}={max_val}\n")
    );
    assert!(render_kv_conf_lossless("", &[("LANG", "sr_RS.UTF-8@latin")]).is_ok());
    assert!(render_kv_conf_lossless("", &[("FONT", "ter-v16n")]).is_ok());
    assert!(render_kv_conf_lossless("", &[("KEY_1", "_val_0.1@mod")]).is_ok());

    // Duplicate keys in `updates` must resolve last-wins without appending duplicates at EOF.
    let dup_updates: KvUpdates<'_> = &[
        ("LANG", "en_US.UTF-8"),
        ("KEYMAP", "fr"),
        ("LANG", "zh_CN.UTF-8"),
    ];
    assert_eq!(
        render_kv_conf_lossless("LANG=old\nLC_TIME=C\nLANG=older\n", dup_updates).unwrap(),
        "LANG=zh_CN.UTF-8\nLC_TIME=C\nLANG=zh_CN.UTF-8\nKEYMAP=fr\n"
    );
    assert_eq!(
        render_kv_conf_lossless("", dup_updates).unwrap(),
        "LANG=zh_CN.UTF-8\nKEYMAP=fr\n"
    );
}

#[test]
fn render_kv_conf_rejects_invalid_keys_and_values() {
    let overlong_key = "A".repeat(33);
    for bad_key in [
        "",
        overlong_key.as_str(),
        "1KEY",
        "lang",
        "Lang",
        "LANG-1",
        "LANG=EVIL",
        " LANG",
        "LANG ",
        "LANG\n",
        "LANG\u{202E}",
        "KÉY",
    ] {
        assert!(
            matches!(
                render_kv_conf_lossless("", &[(bad_key, "en_US.UTF-8")]),
                Err(SystemOpsError::Validation(_))
            ),
            "bad_key={bad_key:?}"
        );
    }

    let overlong_val = "a".repeat(65);
    for bad_val in [
        "",
        overlong_val.as_str(),
        "-us",
        "-",
        "..",
        "a..b",
        "../ter-v16n",
        "us;reboot",
        "us intl",
        "us/intl",
        "us$HOME",
        "\"us\"",
        "us\n",
        "us\u{202E}",
        "café",
        "us=1",
    ] {
        assert!(
            matches!(
                render_kv_conf_lossless("", &[("KEYMAP", bad_val)]),
                Err(SystemOpsError::Validation(_))
            ),
            "bad_val={bad_val:?}"
        );
    }

    assert!(matches!(
        render_kv_conf_lossless("", &[("LANG", "C.UTF-8"), ("KEYMAP", "bad;cmd")]),
        Err(SystemOpsError::Validation(_))
    ));
    // An invalid earlier duplicate must still be rejected even when overridden later.
    assert!(matches!(
        render_kv_conf_lossless("", &[("LANG", "bad;cmd"), ("LANG", "C.UTF-8")]),
        Err(SystemOpsError::Validation(_))
    ));
}

#[test]
fn read_system_locale_vconsole_in_handles_missing_quotes_bidi_and_fault_isolation() {
    let missing = ScopedTempDir::new("locale-missing");
    let _ = std::fs::remove_dir_all(missing.path());
    assert_eq!(
        read_system_locale_vconsole_in(missing.path()),
        SystemLocaleConsole::default()
    );

    // Last-wins semantics and matching single/double quote stripping (mismatched quotes stay intact).
    let dir = ScopedTempDir::new("locale-parse");
    let raw_lang = "# LANG=fr_FR.UTF-8\nLANG=en_US.UTF-8\nLANG='zh_CN.UTF-8'\nLC_TIME=de_DE.UTF-8\n";
    let raw_vcon = "  # KEYMAP=fr\n\n  FONT  =  \"ter-v16n\"  \nKEYMAP=\u{FEFF}us\u{200B}\n";
    std::fs::write(dir.path().join("locale.conf"), raw_lang).unwrap();
    std::fs::write(dir.path().join("vconsole.conf"), raw_vcon).unwrap();

    let got = read_system_locale_vconsole_in(dir.path());
    assert_eq!(got.lang, "zh_CN.UTF-8");
    assert_eq!(got.keymap, "us");
    assert_eq!(got.console_font, "ter-v16n");

    // Bidi/control stripping + 64-char clamping on the winning last assignment, plus mismatched quotes.
    let bidi_dir = ScopedTempDir::new("locale-bidi");
    let mut bidi_lang = String::from("LANG=C.UTF-8\nLANG=\"");
    bidi_lang.extend(ALL_17_BIDI_CHARS);
    bidi_lang.push_str("en_US.UTF-8\t\x07");
    bidi_lang.push_str(&"X".repeat(80));
    bidi_lang.push_str("\"\n");
    std::fs::write(bidi_dir.path().join("locale.conf"), bidi_lang).unwrap();
    std::fs::write(
        bidi_dir.path().join("vconsole.conf"),
        "KEYMAP=\"us'\nFONT=\"ter-v16n\n",
    )
    .unwrap();
    let bidi_got = read_system_locale_vconsole_in(bidi_dir.path());
    assert!(!crate::passkey::has_control_or_bidi(&bidi_got.lang));
    assert_eq!(bidi_got.lang.chars().count(), 64);
    assert!(bidi_got.lang.starts_with("en_US.UTF-8 "));
    assert_eq!(bidi_got.keymap, "\"us'");
    assert_eq!(bidi_got.console_font, "\"ter-v16n");

    // Non-UTF-8 locale.conf must degrade independently without breaking vconsole.conf parsing.
    let bad_utf8 = ScopedTempDir::new("locale-bad-utf8");
    std::fs::write(bad_utf8.path().join("locale.conf"), [0xFF, 0xFE, 0xFD]).unwrap();
    std::fs::write(bad_utf8.path().join("vconsole.conf"), "FONT='ter-v16b'\n").unwrap();
    let isolated = read_system_locale_vconsole_in(bad_utf8.path());
    assert_eq!(isolated.lang, "");
    assert_eq!(isolated.keymap, "");
    assert_eq!(isolated.console_font, "ter-v16b");

    // Pure whitespace/empty inputs are no-ops without touching `/etc` or invoking Polkit.
    assert!(save_system_locale_vconsole_via_polkit("", "", "").is_ok());
    assert!(save_system_locale_vconsole_via_polkit("  ", "\t", "\n").is_ok());
}

#[test]
fn serde_roundtrip_and_regular_users_invariants() {
    let posture = FprintdPosture {
        fingerprint: crate::passkey::FingerprintStatus::Count(1),
        pam_module_installed: true,
        lock: PamRuleState::Direct,
        greetd: PamRuleState::Includes,
        polkit: PamRuleState::EarlySuccess,
    };
    let p_json = serde_json::to_string(&posture).unwrap();
    assert_eq!(serde_json::from_str::<FprintdPosture>(&p_json).unwrap(), posture);
    assert_eq!(
        serde_json::from_str::<FprintdPosture>(
            &serde_json::to_string(&FprintdPosture::default()).unwrap()
        )
        .unwrap(),
        FprintdPosture::default()
    );

    let locale = SystemLocaleConsole {
        lang: "zh_CN.UTF-8".to_string(),
        keymap: "us".to_string(),
        console_font: "ter-v16n".to_string(),
    };
    let l_json = serde_json::to_string(&locale).unwrap();
    assert_eq!(
        serde_json::from_str::<SystemLocaleConsole>(&l_json).unwrap(),
        locale
    );

    let account = ManagedUserAccount {
        username: "alice".to_string(),
        uid: 1000,
        gid: 1000,
        gecos: "Alice".to_string(),
        home: "/var/empty".to_string(),
        shell: "/bin/sh".to_string(),
        groups: vec!["video".to_string(), "wheel".to_string()],
    };
    let a_json = serde_json::to_string(&account).unwrap();
    assert_eq!(
        serde_json::from_str::<ManagedUserAccount>(&a_json).unwrap(),
        account
    );

    let source = niridesk_config::accounts::LocalAccounts::parse(
        "user_b:x:1002:1002::/home/user_b:/bin/sh\nuser_a:x:1001:1001::/home/user_a:/bin/sh\n",
        "user_a:x:1001:\nuser_b:x:1002:\nvideo:x:984:user_a\n",
        "",
        "/bin/sh\n",
        "passwd: files\ngroup: files\n",
    )
    .unwrap();
    let users = source.users();
    assert_eq!(users.len(), 2);
    for pair in users.windows(2) {
        assert!(pair[0].uid <= pair[1].uid);
    }
    for u in users {
        assert!((1000..=60000).contains(&u.uid));
        assert!(!u.username.is_empty());
        assert!(!crate::passkey::has_control_or_bidi(&u.username));
        let mut sorted = u.groups.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(u.groups, sorted);
    }
}
