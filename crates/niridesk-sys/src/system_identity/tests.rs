//! Unit and integration tests for `system_identity` (identity parsing, RFC-1123 validation,
//! KDL custom-keybind injection resistance, transactional persistence, legacy migration, and
//! exhaustive Unicode Bidi / C0+DEL+C1 control / non-control Unicode whitespace hardening).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::niri::shortcuts::{split_command_args, validate_custom_keybind_chord};
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalars (excluding C0/C1 whitespace controls).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const fn is_strictly_sorted(chars: &[char]) -> bool {
    let mut i = 1;
    while i < chars.len() {
        if chars[i - 1] as u32 >= chars[i] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

/// RAII temporary directory (PID + `AtomicU64`) guaranteeing cleanup even on assertion panic.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rfc1123_hostname_validation_accepts_valid_and_rejects_invalid() {
    assert_eq!(
        validate_rfc1123_hostname("arch-niridesk").unwrap(),
        "arch-niridesk"
    );
    assert_eq!(validate_rfc1123_hostname("  node01  ").unwrap(), "node01");
    assert_eq!(validate_rfc1123_hostname("A").unwrap(), "A");
    assert_eq!(
        validate_rfc1123_hostname(&"a".repeat(63)).unwrap().len(),
        63
    );

    for bad in [
        "",
        "   ",
        "-leading",
        "trailing-",
        "has space",
        "has_underscore",
        "fqdn.example",
        "bad/slash",
        "bad;semi",
        "bad\nline",
        "bad\0nul",
        &"a".repeat(64),
    ] {
        assert!(
            validate_rfc1123_hostname(bad).is_err(),
            "expected invalid hostname to fail: {bad:?}"
        );
    }

    let (prog, args) = build_set_hostname_invocation("my-arch-rig").unwrap();
    assert_eq!(prog, "hostnamectl");
    assert_eq!(args, vec!["set-hostname", "my-arch-rig"]);
    assert_eq!(
        build_set_ntp_invocation(true),
        ("timedatectl", vec!["set-ntp".to_string(), "true".to_string()])
    );
    assert_eq!(
        build_set_ntp_invocation(false),
        ("timedatectl", vec!["set-ntp".to_string(), "false".to_string()])
    );
}

#[test]
fn parses_os_release_locale_conf_and_timedatectl_show_ntp_gracefully() {
    let arch = r#"
NAME="Arch Linux"
PRETTY_NAME="Arch Linux"
ID=arch
"#;
    assert_eq!(parse_os_release_pretty_name(arch), "Arch Linux");

    let cachy = "NAME='CachyOS'\nPRETTY_NAME='CachyOS Linux'\n";
    assert_eq!(parse_os_release_pretty_name(cachy), "CachyOS Linux");

    let fallback_name = "NAME=\"EndeavourOS\"\nPRETTY_NAME=\"\"\n";
    assert_eq!(parse_os_release_pretty_name(fallback_name), "EndeavourOS");
    assert_eq!(parse_os_release_pretty_name(""), "Linux");

    assert_eq!(
        parse_timedatectl_show_ntp("NTP=yes\nNTPSynchronized=yes\n"),
        (Some(true), Some(true))
    );
    assert_eq!(
        parse_timedatectl_show_ntp("NTP=no\r\nNTPSynchronized=no\r\n"),
        (Some(false), Some(false))
    );
    assert_eq!(
        parse_timedatectl_show_ntp("NTP=n/a\n"),
        (None, None)
    );
    assert_eq!(parse_timedatectl_show_ntp(""), (None, None));

    assert_eq!(parse_locale_conf("LANG=zh_CN.UTF-8\n"), "zh_CN.UTF-8");
    assert_eq!(
        parse_locale_conf("LANG=\"en_US.UTF-8\"\nLC_ALL=\"C.UTF-8\"\n"),
        "C.UTF-8"
    );
}

#[test]
fn custom_keybind_chord_and_command_validation_rejects_injection() {
    for good in [
        "Mod+Shift+T",
        "Ctrl+Alt+Delete",
        "Print",
        "XF86AudioRaiseVolume",
        "Mod+Page_Up",
        "Mod+1",
    ] {
        assert_eq!(validate_custom_keybind_chord(good).unwrap(), good);
    }

    for bad in [
        "",
        "Mod + T",
        " Mod+T",
        "Mod+T\n",
        "Mod+T\0",
        "Mod+\"T\"",
        "Mod+T{quit;}",
        "Mod+T;exec",
        "Mod++T",
        "+T",
        "Mod+",
        "Mod+'T'",
        "Mod+T//comment",
    ] {
        assert!(
            validate_custom_keybind_chord(bad).is_err(),
            "expected invalid chord to be rejected: {bad:?}"
        );
    }

    assert_eq!(
        split_command_args("alacritty --title \"My Term\"").unwrap(),
        vec!["alacritty", "--title", "My Term"]
    );
    assert!(split_command_args("").is_err());
    assert!(split_command_args("alacritty \"unclosed").is_err());
}


#[tokio::test]
async fn probe_system_identity_returns_populated_universal_fields() {
    // Do not rely on the developer's host name, installed system services,
    // or locale. The status fixture never contacts the system bus.
    let info = super::identity_probe::probe_from(
        |files| match files {
            ["/etc/os-release", "/usr/lib/os-release"] => Some("PRETTY_NAME=\"Example OS\"".into()),
            ["/proc/sys/kernel/hostname", "/etc/hostname"] => Some("lab-node".into()),
            ["/proc/sys/kernel/osrelease"] => Some("6.0-demo".into()),
            ["/etc/locale.conf"] => Some("LANG=en_GB.UTF-8".into()),
            _ => panic!("unexpected identity source"),
        },
        std::future::ready((Some(true), None)),
    )
    .await;
    assert_eq!(info.hostname, "lab-node");
    assert_eq!(info.os_pretty_name, "Example OS");
    assert_eq!(info.kernel_release, "6.0-demo");
    assert_eq!(info.system_locale, "en_GB.UTF-8");
    assert_eq!((info.ntp_enabled, info.ntp_synchronized), (Some(true), None));
    assert!(!info.hostname.is_empty());
    assert!(!info.os_pretty_name.is_empty());
    assert!(!info.kernel_release.is_empty());
    assert_eq!(info.arch, env::consts::ARCH);
    assert!(!info.system_locale.is_empty());
}

#[test]
fn read_first_nonempty_skips_oversized_non_proc_file_and_falls_back() {
    let dir = TempDir::new("niridesk-identity-oversized");
    let oversized = dir.path().join("oversized-os-release");
    let fallback = dir.path().join("fallback-os-release");

    let mut huge = String::from("PRETTY_NAME=\"Too Big\"\n# ");
    huge.push_str(&"a".repeat(64 * 1024 + 1));
    fs::write(&oversized, huge).unwrap();
    fs::write(&fallback, "Arch Fallback\n").unwrap();

    let oversized_s = oversized.to_str().unwrap();
    let fallback_s = fallback.to_str().unwrap();

    assert_eq!(
        super::identity_probe::read_first_nonempty(&[oversized_s]),
        None
    );
    assert_eq!(
        super::identity_probe::read_first_nonempty(&[oversized_s, fallback_s]).as_deref(),
        Some("Arch Fallback")
    );
    let ws_only = dir.path().join("ws-only");
    fs::write(&ws_only, "  \t\r\n\u{00A0}  ").unwrap();
    let missing = dir.path().join("does-not-exist");
    assert_eq!(
        super::identity_probe::read_first_nonempty(&[
            missing.to_str().unwrap(),
            ws_only.to_str().unwrap(),
        ]),
        None
    );
}

#[test]
fn identity_parsers_and_hostname_sanitize_bidi_and_controls() {
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
    const { assert!(is_strictly_sorted(&CANONICAL_17_BIDI)) };
    const { assert!(NON_CONTROL_UNICODE_WS_18.len() == 18) };
    const { assert!(is_strictly_sorted(&NON_CONTROL_UNICODE_WS_18)) };

    let bidi_all: String = CANONICAL_17_BIDI.iter().collect();
    assert_eq!(
        parse_os_release_pretty_name(&format!("PRETTY_NAME=\"Arch\t{bidi_all}Linux\x07\"\n")),
        "Arch Linux"
    );
    assert_eq!(
        parse_locale_conf(&format!("LANG=\"en_US{bidi_all}.UTF-8\x1b\"\n")),
        "en_US.UTF-8"
    );
    assert!(validate_rfc1123_hostname("node01\n").is_err());

    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing Bidi U+{:04X}", ch as u32);
        assert_eq!(parse_os_release_pretty_name(&format!("PRETTY_NAME=\"Arch{ch}Linux\"\n")), "ArchLinux");
        assert_eq!(parse_os_release_pretty_name(&format!("PRETTY_NAME=\"{ch}\"\nNAME=\"Fallback\"\n")), "Fallback");
        assert_eq!(parse_locale_conf(&format!("LANG=\"en_US{ch}.UTF-8\"\n")), "en_US.UTF-8");
        assert!(validate_rfc1123_hostname(&format!("node{ch}01")).is_err(), "hostname U+{:04X}", ch as u32);
        assert!(validate_custom_keybind_chord(&format!("Mod{ch}+T")).is_err(), "chord U+{:04X}", ch as u32);
        assert!(split_command_args(&format!("echo {ch}ok")).is_err(), "argv U+{:04X}", ch as u32);
    }
}

#[test]
fn identity_parsers_and_validators_exhaustive_65_controls() {
    let mut count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        count += 1;
        assert!(validate_rfc1123_hostname(&format!("host{ch}01")).is_err(), "hostname U+{:04X}", ch as u32);
        assert!(validate_custom_keybind_chord(&format!("Mod{ch}+K")).is_err(), "chord U+{:04X}", ch as u32);
        if ch == '\t' {
            assert_eq!(split_command_args("echo\tok").unwrap(), vec!["echo", "ok"]);
        } else {
            assert!(split_command_args(&format!("echo {ch}ok")).is_err(), "argv U+{:04X}", ch as u32);
        }

        // `raw.lines()` splits on `\n` (0x0A), so test line-internal controls on all other 64.
        if ch == '\n' {
            continue;
        }
        let parsed_os = parse_os_release_pretty_name(&format!("PRETTY_NAME=\"A{ch}B\"\n"));
        let parsed_lc = parse_locale_conf(&format!("LANG=\"en{ch}US\"\n"));
        // NOTE: `raw.lines()` does not split on bare `\r` (0x0D), so a CR inside a value stays on
        // the same line and `sanitize_identity_value` collapses `\r` (and `\t`, `\x0B`, `\x0C`,
        // `\x85`) to `' '` because `is_whitespace()` runs before `is_control()`.
        let expected_os = if ch.is_whitespace() { "A B" } else { "AB" };
        let expected_lc = if ch.is_whitespace() { "en US" } else { "enUS" };
        assert_eq!(parsed_os, expected_os, "os_release ctrl U+{:04X}", ch as u32);
        assert_eq!(parsed_lc, expected_lc, "locale ctrl U+{:04X}", ch as u32);
    }
    assert_eq!(count, 65);
}

#[test]
fn identity_parsers_and_validators_all_18_non_control_unicode_ws() {
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert!(ws.is_whitespace() && !ws.is_control());
        // `sanitize_identity_value` collapses all Unicode whitespace scalars to single ASCII ' '.
        assert_eq!(parse_os_release_pretty_name(&format!("PRETTY_NAME=\"Arch{ws}Linux\"\n")), "Arch Linux");
        assert_eq!(parse_locale_conf(&format!("LANG=\"en{ws}US\"\n")), "en US");
        assert!(validate_rfc1123_hostname(&format!("node{ws}01")).is_err(), "hostname U+{:04X}", ws as u32);
        assert!(validate_custom_keybind_chord(&format!("Mod{ws}+T")).is_err(), "chord U+{:04X}", ws as u32);
        assert_eq!(split_command_args(&format!("alacritty{ws}--help")).unwrap(), vec!["alacritty", "--help"]);
        assert!(
            validate_rfc1123_hostname(&format!("{ws}node01{ws}")).is_err(),
            "hostname outer ws U+{:04X}",
            ws as u32
        );
    }
}

#[test]
fn identity_edge_boundaries_and_error_message_purity() {
    // Escaped quotes/backslashes, dangling trailing backslash, single quote, and unbalanced quote.
    assert_eq!(
        parse_os_release_pretty_name("PRETTY_NAME=\"Arch \\\"Pro\\\" \\\\ Linux\"\n"),
        "Arch \"Pro\" \\ Linux"
    );
    // Dangling trailing backslash inside double quotes is preserved.
    assert_eq!(
        parse_os_release_pretty_name("PRETTY_NAME=\"Arch\\\"\n"),
        "Arch\\"
    );
    assert_eq!(parse_os_release_pretty_name("PRETTY_NAME=\"\n"), "\"");
    assert_eq!(
        parse_os_release_pretty_name("# PRETTY_NAME=\"Ignored\"\nno_equals_line\nNAME='Arch'\n"),
        "Arch"
    );
    // Precedence independent of key order; later duplicate wins; 256-char cap trims trailing ' '.
    assert_eq!(
        parse_os_release_pretty_name("PRETTY_NAME=\"First\"\nNAME=\"Second\"\nPRETTY_NAME=\"Third\"\n"),
        "Third"
    );
    let long_val = format!("{} extra", "a".repeat(255));
    assert_eq!(
        parse_os_release_pretty_name(&format!("PRETTY_NAME=\"{long_val}\"\n")).len(),
        255
    );
    assert_eq!(
        parse_locale_conf("LC_ALL=\"C.UTF-8\"\nLANG=\"zh_CN.UTF-8\"\n"),
        "C.UTF-8"
    );
    assert_eq!(
        parse_locale_conf("LANG=\"zh_CN.UTF-8\"\nLC_ALL=\"  \"\n"),
        "zh_CN.UTF-8"
    );
    // `timedatectl show` boolean variants and line edge cases.
    assert_eq!(
        parse_timedatectl_show_ntp("NTP=TRUE\nNTPSynchronized=1\n"),
        (Some(true), Some(true))
    );
    assert_eq!(
        parse_timedatectl_show_ntp("NTP=False\nNTPSynchronized=0\nno_equals\n\n"),
        (Some(false), Some(false))
    );
    // RFC-1123 hostname error propagation and single-language ASCII error purity (no CJK/Bidi).
    let errs = [
        validate_rfc1123_hostname("bad\u{202E}host").unwrap_err(),
        validate_rfc1123_hostname("-lead").unwrap_err(),
        validate_rfc1123_hostname("nöde").unwrap_err(),
        validate_custom_keybind_chord("Mod+").unwrap_err(),
        split_command_args("echo \"unclosed").unwrap_err(),
        build_set_hostname_invocation("").unwrap_err(),
    ];
    for err in errs {
        let msg = err.to_string();
        assert!(!msg.is_empty());
        assert!(msg.is_ascii(), "expected pure ASCII/English error: {msg:?}");
        assert!(msg.chars().all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)));
    }
}
