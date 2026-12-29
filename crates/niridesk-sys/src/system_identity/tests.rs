//! Unit and integration tests for `system_identity` (identity parsing, RFC-1123 validation,
//! KDL custom-keybind injection resistance, transactional persistence, legacy migration, and
//! exhaustive Unicode Bidi / C0+DEL+C1 control / non-control Unicode whitespace hardening).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::keybinds_codec::CUSTOM_BINDS_FILE_HEADER;
use super::*;
use crate::niri::parse_niri_keybinds;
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

#[test]
fn custom_keybinds_kdl_round_trip_preserves_render_guard_and_cleans_up_empty() {
    let existing = r#"// NiriDesk · Machine-Local Overrides

// BEGIN NIRIDESK-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END NIRIDESK-RENDER-GUARD

// User custom rule outside managed block
window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;

    let entries = vec![
        CustomKeybindEntry {
            chord: "Mod+Shift+T".into(),
            command: vec!["alacritty".into(), "--title".into(), "Dev \"Shell\"".into()],
            allow_when_locked: true,
            title: "Custom \"Dev\" Terminal".into(),
        },
        CustomKeybindEntry {
            chord: "Mod+Alt+F".into(),
            command: vec!["firefox".into()],
            allow_when_locked: false,
            title: String::new(),
        },
    ];

    let updated = upsert_custom_keybinds_in_local_kdl(existing, &entries).unwrap();
    assert!(updated.contains("// BEGIN NIRIDESK-RENDER-GUARD"));
    assert!(updated.contains("// END NIRIDESK-RENDER-GUARD"));
    assert!(updated.contains("match app-id=\"^firefox$\""));
    assert!(updated.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(updated.contains(CUSTOM_BINDS_END_MARKER));

    let parsed = parse_custom_keybinds_from_local_kdl(&updated);
    assert_eq!(parsed, entries);

    // Second upsert replaces block cleanly without duplicating markers or touching render guard
    let updated_2 = upsert_custom_keybinds_in_local_kdl(&updated, &entries[..1]).unwrap();
    assert_eq!(updated_2.matches(CUSTOM_BINDS_BEGIN_MARKER).count(), 1);
    assert_eq!(parse_custom_keybinds_from_local_kdl(&updated_2), entries[..1]);
    assert!(updated_2.contains("// BEGIN NIRIDESK-RENDER-GUARD"));

    // Empty list cleanly removes marker block while keeping everything outside intact
    let cleaned = upsert_custom_keybinds_in_local_kdl(&updated_2, &[]).unwrap();
    assert!(!cleaned.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(!cleaned.contains(CUSTOM_BINDS_END_MARKER));
    assert!(parse_custom_keybinds_from_local_kdl(&cleaned).is_empty());
    assert_eq!(cleaned, existing);
}

#[tokio::test]
async fn save_custom_keybinds_validated_isolates_custom_binds_from_render_guard_and_local() {
    let dir = TempDir::new("niridesk-custom-binds-io");
    let niri_dir = dir.path().join("niri");
    let conf_dir = niri_dir.join("conf");
    fs::create_dir_all(&conf_dir).unwrap();

    let root_kdl = concat!(
        "include optional=true \"conf/render-guard.kdl\"\n",
        "include optional=true \"conf/custom-binds.kdl\"\n",
        "include optional=true \"conf/local.kdl\"\n",
    );
    fs::write(niri_dir.join("config.kdl"), root_kdl).unwrap();

    let initial_guard = r#"// BEGIN NIRIDESK-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END NIRIDESK-RENDER-GUARD
"#;
    let initial_local = r#"// Pure user manual overrides
window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;
    fs::write(conf_dir.join("render-guard.kdl"), initial_guard).unwrap();
    fs::write(conf_dir.join("local.kdl"), initial_local).unwrap();

    let entries = vec![CustomKeybindEntry {
        chord: "Mod+Shift+Y".into(),
        command: vec!["alacritty".into(), "-e".into(), "yazi".into()],
        allow_when_locked: true,
        title: "Launch Yazi".into(),
    }];

    save_custom_keybinds_validated(&niri_dir, &entries)
        .await
        .expect("valid custom keybinds pass niri validate and atomic write");

    let loaded = load_custom_keybinds(&niri_dir);
    assert_eq!(loaded, entries);

    let custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
    assert!(custom_raw.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(custom_raw.contains("Mod+Shift+Y"));
    assert_eq!(
        fs::read_to_string(conf_dir.join("render-guard.kdl")).unwrap(),
        initial_guard
    );
    assert_eq!(
        fs::read_to_string(conf_dir.join("local.kdl")).unwrap(),
        initial_local
    );

    let all_binds = parse_niri_keybinds(niri_dir.join("config.kdl")).unwrap();
    assert!(all_binds.iter().any(|b| {
        b.chord == "Mod+Shift+Y"
            && b.allow_when_locked
            && b.title.as_deref() == Some("Launch Yazi")
    }));

    // Invalid entry must fail without modifying disk
    let bad = vec![CustomKeybindEntry {
        chord: "Mod+T { bad; }".into(),
        command: vec!["alacritty".into()],
        allow_when_locked: false,
        title: String::new(),
    }];
    assert!(save_custom_keybinds_validated(&niri_dir, &bad).await.is_err());
    assert_eq!(load_custom_keybinds(&niri_dir), entries);

    // Cleaning up removes marker block from custom-binds.kdl and keeps render-guard & local intact
    save_custom_keybinds_validated(&niri_dir, &[])
        .await
        .expect("cleanup save succeeds");
    assert!(load_custom_keybinds(&niri_dir).is_empty());
    let final_custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
    assert!(!final_custom_raw.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(!final_custom_raw.contains(CUSTOM_BINDS_END_MARKER));
    assert_eq!(
        fs::read_to_string(conf_dir.join("render-guard.kdl")).unwrap(),
        initial_guard
    );
    assert_eq!(
        fs::read_to_string(conf_dir.join("local.kdl")).unwrap(),
        initial_local
    );
}

#[tokio::test]
async fn legacy_local_kdl_custom_binds_fallback_and_migration_strips_only_custom_block() {
    let dir = TempDir::new("niridesk-custom-binds-migrate");
    let niri_dir = dir.path().join("niri");
    let conf_dir = niri_dir.join("conf");
    fs::create_dir_all(&conf_dir).unwrap();

    let root_kdl = concat!(
        "include optional=true \"conf/render-guard.kdl\"\n",
        "include optional=true \"conf/custom-binds.kdl\"\n",
        "include optional=true \"conf/local.kdl\"\n",
    );
    fs::write(niri_dir.join("config.kdl"), root_kdl).unwrap();

    let legacy_local = r#"// NiriDesk · Machine-Local Overrides

// BEGIN NIRIDESK-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END NIRIDESK-RENDER-GUARD

// BEGIN NIRIDESK-CUSTOM-BINDS
binds {
    Mod+Shift+Y allow-when-locked=true hotkey-overlay-title="Legacy Yazi" { spawn "alacritty" "-e" "yazi"; }
}
// END NIRIDESK-CUSTOM-BINDS

window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;
    fs::write(conf_dir.join("local.kdl"), legacy_local).unwrap();
    // Also verify fallback works when custom-binds.kdl exists as header-only template.
    fs::write(conf_dir.join("custom-binds.kdl"), CUSTOM_BINDS_FILE_HEADER).unwrap();

    let fallback_loaded = load_custom_keybinds(&niri_dir);
    assert_eq!(fallback_loaded.len(), 1);
    assert_eq!(fallback_loaded[0].chord, "Mod+Shift+Y");
    assert_eq!(fallback_loaded[0].title, "Legacy Yazi");

    let migrated_entries = vec![CustomKeybindEntry {
        chord: "Mod+Shift+U".into(),
        command: vec!["alacritty".into()],
        allow_when_locked: false,
        title: "Migrated Term".into(),
    }];
    save_custom_keybinds_validated(&niri_dir, &migrated_entries)
        .await
        .expect("migration save succeeds");

    assert_eq!(load_custom_keybinds(&niri_dir), migrated_entries);
    let custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
    assert!(custom_raw.contains("Mod+Shift+U"));

    // Legacy NIRIDESK-CUSTOM-BINDS block must be stripped from conf/local.kdl,
    // while NIRIDESK-RENDER-GUARD and user window-rule stay 100% preserved.
    let local_after = fs::read_to_string(conf_dir.join("local.kdl")).unwrap();
    assert!(!local_after.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(!local_after.contains(CUSTOM_BINDS_END_MARKER));
    assert!(local_after.contains("// BEGIN NIRIDESK-RENDER-GUARD"));
    assert!(local_after.contains("match app-id=\"^firefox$\""));

    // Deleting all custom binds when only legacy local.kdl has a block also strips it cleanly.
    fs::remove_file(conf_dir.join("custom-binds.kdl")).unwrap();
    fs::write(conf_dir.join("local.kdl"), legacy_local).unwrap();
    save_custom_keybinds_validated(&niri_dir, &[])
        .await
        .expect("empty save strips legacy block from local.kdl");
    assert!(!conf_dir.join("custom-binds.kdl").exists());
    let local_cleaned = fs::read_to_string(conf_dir.join("local.kdl")).unwrap();
    assert!(!local_cleaned.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(local_cleaned.contains("match app-id=\"^firefox$\""));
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
    // `command_in_path` rejects unsafe relative/empty/slash/NUL binary names.
    for bad_bin in ["", ".", "..", "a/b", "ls\0"] {
        assert!(!super::identity_probe::command_in_path(bad_bin));
    }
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
