//! Unit tests for `keyring_audit` 6-state classification, PAM rule parsing/patching,
//! filesystem inspection, Unicode/control/Bidi resilience, and Polkit installer TOCTOU guards.
//!
//! - **Owns**: Offline unit tests for `keyring_audit::{types, pam_rules, probe_and_apply}`.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::probe_and_apply::build_polkit_pam_install_args;
use super::types::{LOGIN_COLLECTION_PATH, MAX_PAM_FILE_BYTES};
use super::*;

static SEQ: AtomicU64 = AtomicU64::new(1);

const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{FEFF}',
    '\u{2060}',
];

const UNICODE_WS_CHARS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    (0u8..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u8..=0x9F)
        .map(char::from)
        .collect()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = env::temp_dir().join(format!(
            "niridesk-keyring-audit-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn classifies_all_six_keyring_states_and_truth_table_boundaries() {
    let all_states = [
        KeyringUnlockState::NotInstalled,
        KeyringUnlockState::ServiceInactive,
        KeyringUnlockState::LoginCollectionMissing,
        KeyringUnlockState::Locked,
        KeyringUnlockState::Unlocked,
        KeyringUnlockState::Indeterminate,
    ];
    assert_eq!(KeyringUnlockState::default(), KeyringUnlockState::Indeterminate);

    // Every state produces pure single-language zh_CN / en_US labels and snake_case serde roundtrip.
    for state in all_states {
        let zh = state.short_label(true);
        let en = state.short_label(false);
        assert!(!zh.is_empty() && !en.is_empty());
        assert!(!zh.bytes().any(|b| b.is_ascii_alphabetic()), "mixed Latin in zh label: {zh}");
        assert!(!en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)), "mixed CJK in en label: {en}");
        let json = serde_json::to_string(&state).expect("serialize state");
        let back: KeyringUnlockState = serde_json::from_str(&json).expect("deserialize state");
        assert_eq!(back, state);
    }

    // D-Bus disconnected: NotInstalled iff both daemon and PAM module absent.
    for (daemon, pam, expected) in [
        (false, false, KeyringUnlockState::NotInstalled),
        (true, false, KeyringUnlockState::Indeterminate),
        (false, true, KeyringUnlockState::Indeterminate),
        (true, true, KeyringUnlockState::Indeterminate),
    ] {
        assert_eq!(classify_keyring_state(daemon, pam, false, None, None, None), expected);
    }

    // D-Bus connected, no owner: NotInstalled iff both absent, else ServiceInactive.
    for (daemon, pam, expected) in [
        (false, false, KeyringUnlockState::NotInstalled),
        (true, false, KeyringUnlockState::ServiceInactive),
        (false, true, KeyringUnlockState::ServiceInactive),
        (true, true, KeyringUnlockState::ServiceInactive),
    ] {
        assert_eq!(classify_keyring_state(daemon, pam, true, Some(false), None, None), expected);
    }

    // Owner indeterminate (`None`) always yields Indeterminate even if nothing is installed.
    assert_eq!(
        classify_keyring_state(false, false, true, None, None, None),
        KeyringUnlockState::Indeterminate
    );

    // Owner active: covers collection resolution & lock-bit combinations.
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), None, None),
        KeyringUnlockState::Indeterminate
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(None), Some(true)),
        KeyringUnlockState::LoginCollectionMissing
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(Some(LOGIN_COLLECTION_PATH)), Some(true)),
        KeyringUnlockState::Locked
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(Some(LOGIN_COLLECTION_PATH)), Some(false)),
        KeyringUnlockState::Unlocked
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(Some(LOGIN_COLLECTION_PATH)), None),
        KeyringUnlockState::Indeterminate
    );
}

#[test]
fn pam_status_predicates_cover_every_gating_flag() {
    let base = KeyringPamStatus {
        pam_module_installed: true,
        greetd_pam_present: true,
        greetd_auth_configured: true,
        greetd_session_configured: true,
        greeter_pam_isolated: true,
        passwd_pam_present: true,
        passwd_sync_configured: true,
    };
    assert!(base.greetd_autounlock_ready());
    assert!(!base.can_apply_pam_remediation());

    // Greeter isolation does not block greetd_autounlock_ready, but enables remediation.
    let mut no_greeter = base.clone();
    no_greeter.greeter_pam_isolated = false;
    assert!(no_greeter.greetd_autounlock_ready());
    assert!(no_greeter.can_apply_pam_remediation());

    // Missing module blocks both predicates regardless of missing rules.
    let mut no_mod = base.clone();
    no_mod.pam_module_installed = false;
    no_mod.greetd_auth_configured = false;
    no_mod.passwd_sync_configured = false;
    assert!(!no_mod.greetd_autounlock_ready());
    assert!(!no_mod.can_apply_pam_remediation());

    // Missing greetd file: cannot remediate greetd, only passwd if present and unconfigured.
    let mut no_greetd = base.clone();
    no_greetd.greetd_pam_present = false;
    no_greetd.greetd_auth_configured = false;
    no_greetd.greeter_pam_isolated = false;
    assert!(!no_greetd.greetd_autounlock_ready());
    assert!(!no_greetd.can_apply_pam_remediation());
    no_greetd.passwd_sync_configured = false;
    assert!(no_greetd.can_apply_pam_remediation());

    // Missing passwd file does not trigger remediation when greetd is already fully ready.
    let mut no_passwd = base;
    no_passwd.passwd_pam_present = false;
    no_passwd.passwd_sync_configured = false;
    assert!(!no_passwd.can_apply_pam_remediation());
}

#[test]
fn pam_rule_parser_ignores_comments_and_handles_complex_module_tokens() {
    let commented = "\
# auth optional pam_gnome_keyring.so
# session optional pam_gnome_keyring.so auto_start
auth include system-local-login
session optional pam_gnome_keyring.so # auto_start
";
    assert!(!pam_text_has_keyring_rule(commented, "auth", false));
    assert!(pam_text_has_keyring_rule(commented, "session", false));
    assert!(!pam_text_has_keyring_rule(commented, "session", true));

    let dashed = "\
-auth optional /usr/lib/security/pam_gnome_keyring.so
-session optional pam_gnome_keyring.so auto_start
-password optional pam_gnome_keyring.so
";
    assert!(pam_text_has_keyring_rule(dashed, "auth", false));
    assert!(pam_text_has_keyring_rule(dashed, "session", true));
    assert!(pam_text_has_keyring_rule(dashed, "password", false));

    // Bracket control syntax with spaces and inline trailing comments.
    let bracketed = "auth [success=1 default=ignore] pam_gnome_keyring.so # inline note\n";
    assert!(pam_text_has_keyring_rule(bracketed, "auth", false));
    assert!(!pam_text_has_keyring_rule(bracketed, "session", false));

    // Lookalike module filenames must never match.
    for fake in [
        "auth optional libpam_gnome_keyring.so\n",
        "auth optional pam_gnome_keyring.so.bak\n",
        "auth optional evil_pam_gnome_keyring.so\n",
        "auth optional\n",
        "",
    ] {
        assert!(!pam_text_has_keyring_rule(fake, "auth", false), "false positive on {fake:?}");
    }

    // Repeated leading dashes (e.g. `--auth`, `---session`, `--password`) are invalid PAM syntax
    // and must be rejected; only a single optional `-` prefix is allowed.
    for bad_prefix in [
        "--auth optional pam_gnome_keyring.so\n",
        "---auth optional pam_gnome_keyring.so\n",
        "--session optional pam_gnome_keyring.so auto_start\n",
        "--password optional pam_gnome_keyring.so\n",
    ] {
        let kind = if bad_prefix.contains("session") {
            "session"
        } else if bad_prefix.contains("password") {
            "password"
        } else {
            "auth"
        };
        assert!(
            !pam_text_has_keyring_rule(bad_prefix, kind, kind == "session"),
            "must reject repeated dash prefix in {bad_prefix:?}"
        );
    }
}

#[test]
fn pam_rule_parser_handles_unicode_ws_bidi_and_control_chars() {
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(BIDI_CHARS.len(), 17);
    assert_eq!(UNICODE_WS_CHARS.len(), 18);

    // Rust `split_whitespace` / `trim` treat all 18 non-ASCII Unicode whitespace chars as separators.
    for ws in UNICODE_WS_CHARS {
        let line = format!("{ws}auth{ws}optional{ws}pam_gnome_keyring.so{ws}\n");
        assert!(
            pam_text_has_keyring_rule(&line, "auth", false),
            "Unicode whitespace U+{:04X} should tokenize cleanly",
            ws as u32
        );
    }

    // Attaching any Bidi override/format char to the module token must NOT produce a false match.
    for bidi in BIDI_CHARS {
        let line = format!("auth optional pam_gnome_keyring.so{bidi}\n");
        assert!(
            !pam_text_has_keyring_rule(&line, "auth", false),
            "Bidi U+{:04X} should not match bare module token",
            bidi as u32
        );
    }

    // C0/DEL/C1 controls attached to module token: non-whitespace controls break the match.
    for ctrl in controls {
        let line = format!("auth optional pam_gnome_keyring.so{ctrl}\n");
        let matched = pam_text_has_keyring_rule(&line, "auth", false);
        if ctrl.is_whitespace() {
            assert!(matched, "whitespace control U+{:04X} should still separate tokens", ctrl as u32);
        } else {
            assert!(!matched, "control U+{:04X} should not match bare module token", ctrl as u32);
        }
    }
}

#[test]
fn greetd_and_passwd_pam_patchers_preserve_custom_rules_and_are_idempotent() {
    let custom_greetd = "\
#%PAM-1.0
auth       required     pam_securetty.so
auth       sufficient   pam_u2f.so cue
auth       include      system-local-login
account    include      system-local-login
session    include      system-local-login
";
    let once = render_greetd_pam_with_keyring(custom_greetd).unwrap();
    let twice = render_greetd_pam_with_keyring(&once).unwrap();
    assert_eq!(once, twice, "greetd patcher must be strictly idempotent");
    assert!(once.contains("pam_u2f.so cue"));
    assert!(pam_text_has_keyring_rule(&once, "auth", false));
    assert!(pam_text_has_keyring_rule(&once, "session", true));
    let auth_sys_pos = once.find("auth       include      system-local-login").unwrap();
    let auth_kr_pos = once.find("auth       optional     pam_gnome_keyring.so").unwrap();
    assert!(auth_kr_pos > auth_sys_pos);

    // Partial config: auth present, session missing `auto_start` -> only adds session line.
    let partial = "auth optional pam_gnome_keyring.so\nsession optional pam_gnome_keyring.so\n";
    let patched = render_greetd_pam_with_keyring(partial).unwrap();
    assert_eq!(patched.matches("auth").count(), 1);
    assert!(pam_text_has_keyring_rule(&patched, "session", true));
    assert_eq!(render_greetd_pam_with_keyring(&patched).unwrap(), patched);

    // Empty / comment-only inputs append missing rules cleanly without panicking.
    let from_empty = render_greetd_pam_with_keyring("").unwrap();
    assert!(pam_text_has_keyring_rule(&from_empty, "auth", false));
    assert!(pam_text_has_keyring_rule(&from_empty, "session", true));
    let pw_empty = render_passwd_pam_with_keyring("").unwrap();
    assert!(pam_text_has_keyring_rule(&pw_empty, "password", false));

    // Commented `system-local-login` must not act as insertion anchor.
    let comment_anchor = "# auth include system-local-login\nauth required pam_unix.so\n";
    let out_comment = render_greetd_pam_with_keyring(comment_anchor).unwrap();
    assert!(out_comment.find("pam_unix.so").unwrap() < out_comment.find("pam_gnome_keyring.so").unwrap());

    // Invalid `--auth` / `--password` anchors are ignored by patchers and valid rules are still added.
    let dbl_dash_greetd = "--auth include system-local-login\nauth required pam_unix.so\n";
    let out_dbl = render_greetd_pam_with_keyring(dbl_dash_greetd).unwrap();
    assert!(out_dbl.find("pam_unix.so").unwrap() < out_dbl.find("pam_gnome_keyring.so").unwrap());
    let dbl_dash_passwd = "--password include system-auth\npassword required pam_unix.so\n";
    let out_dbl_pw = render_passwd_pam_with_keyring(dbl_dash_passwd).unwrap();
    assert!(out_dbl_pw.find("pam_unix.so").unwrap() < out_dbl_pw.find("pam_gnome_keyring.so").unwrap());

    // Already-configured text returns verbatim (including missing trailing newline).
    let already = "auth optional pam_gnome_keyring.so\nsession optional pam_gnome_keyring.so auto_start";
    assert_eq!(render_greetd_pam_with_keyring(already).unwrap(), already);

    // Passwd patcher with tab indentation preserves existing lines and is idempotent.
    let custom_passwd = "#%PAM-1.0\nauth\t\tinclude\t\tsystem-auth\npassword\tinclude\t\tsystem-auth\n";
    let pw_once = render_passwd_pam_with_keyring(custom_passwd).unwrap();
    let pw_twice = render_passwd_pam_with_keyring(&pw_once).unwrap();
    assert_eq!(pw_once, pw_twice, "passwd patcher must be strictly idempotent");
    assert!(pam_text_has_keyring_rule(&pw_once, "password", false));
}

#[test]
fn rejects_nul_bytes_and_enforces_exact_max_pam_size_boundary() {
    assert!(render_greetd_pam_with_keyring("auth\0bad").is_err());
    assert!(render_passwd_pam_with_keyring("password\0bad").is_err());

    // Exact ceiling (MAX_PAM_FILE_BYTES) succeeds; ceiling + 1 fails.
    let at_limit = "#".repeat(MAX_PAM_FILE_BYTES);
    assert!(render_greetd_pam_with_keyring(&at_limit).is_ok());
    assert!(render_passwd_pam_with_keyring(&at_limit).is_ok());

    let over_limit = "a".repeat(MAX_PAM_FILE_BYTES + 1);
    assert!(render_greetd_pam_with_keyring(&over_limit).is_err());
    assert!(render_passwd_pam_with_keyring(&over_limit).is_err());
}

#[test]
fn inspects_temp_pam_dir_edge_cases_and_missing_or_directory_entries() {
    let dir = TempDir::new("inspect");
    let pam_dir = dir.path().join("pam.d");
    let mod_path = dir.path().join("pam_gnome_keyring.so");

    // Non-existent pam_dir and module degrade cleanly without errors.
    let empty = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(!empty.pam_module_installed);
    assert!(!empty.greetd_pam_present);
    assert!(!empty.passwd_pam_present);
    assert!(!empty.greeter_pam_isolated);
    assert!(!empty.can_apply_pam_remediation());

    fs::create_dir_all(&pam_dir).unwrap();
    // Directory standing in for `greetd` must not be treated as a regular PAM file.
    fs::create_dir_all(pam_dir.join("greetd")).unwrap();
    fs::write(pam_dir.join("passwd"), "password include system-auth\n").unwrap();
    fs::write(&mod_path, b"elf").unwrap();
    let dir_entry = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(!dir_entry.greetd_pam_present);
    assert!(!dir_entry.greetd_auth_configured);
    assert!(dir_entry.passwd_pam_present);
    assert!(dir_entry.can_apply_pam_remediation());

    // Replace `greetd` dir with a regular file and verify full transition to ready.
    fs::remove_dir_all(pam_dir.join("greetd")).unwrap();
    fs::write(
        pam_dir.join("greetd"),
        "auth include system-local-login\nsession include system-local-login\n",
    )
    .unwrap();
    let missing = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(missing.greetd_pam_present);
    assert!(!missing.greetd_autounlock_ready());
    assert!(!missing.greeter_pam_isolated);
    assert!(missing.can_apply_pam_remediation());

    let g = render_greetd_pam_with_keyring(&fs::read_to_string(pam_dir.join("greetd")).unwrap()).unwrap();
    let p = render_passwd_pam_with_keyring(&fs::read_to_string(pam_dir.join("passwd")).unwrap()).unwrap();
    fs::write(pam_dir.join("greetd"), g).unwrap();
    fs::write(pam_dir.join("passwd"), p).unwrap();
    fs::write(pam_dir.join("greetd-greeter"), GREETD_GREETER_PAM_TEMPLATE).unwrap();

    let ready = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(ready.greetd_autounlock_ready());
    assert!(ready.greeter_pam_isolated);
    assert!(ready.passwd_sync_configured);
    assert!(!ready.can_apply_pam_remediation());

    // NOTE: `inspect_keyring_pam_status_in` reads up to 256 KiB with `reject_symlink = false`,
    // whereas `render_*_pam_with_keyring` rejects > 64 KiB (`MAX_PAM_FILE_BYTES`) and
    // `configure_greetd_keyring_pam_via_polkit` rejects symlinks.
    let target = dir.path().join("real-passwd");
    fs::write(&target, "password optional pam_gnome_keyring.so\n").unwrap();
    let _ = fs::remove_file(pam_dir.join("passwd"));
    symlink(&target, pam_dir.join("passwd")).unwrap();
    let sym = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(sym.passwd_sync_configured);
}

#[test]
fn polkit_pam_install_args_enforce_symlink_guard_and_preserve_special_paths() {
    // Empty pair list still emits the guarded shell wrapper cleanly.
    let empty = build_polkit_pam_install_args(&[]);
    assert_eq!(empty.len(), 5);
    assert_eq!(empty[0], "/usr/bin/sh");
    assert_eq!(empty[1], "-eu");
    assert_eq!(empty[2], "-c");
    assert_eq!(empty[4], "_");

    let script = &empty[3];
    assert!(script.contains("trap cleanup EXIT"));
    // Both pre-install and pre-mv TOCTOU symlink guards must be present.
    assert_eq!(script.matches("[ ! -L \"$dst\" ]").count(), 2);
    assert!(script.contains("mv -f -- \"$tmp\" \"$dst\""));
    assert!(script.contains("install -m 0644 -o root -g root -- \"$src\" \"$tmp\""));

    // Special shell metacharacters stay isolated as discrete argv elements, never interpolated.
    let tricky_src = "/run/user/1000/dir with 'quotes' $(id) & $HOME".to_string();
    let tricky_dst = "/etc/pam.d/greetd".to_string();
    let args = build_polkit_pam_install_args(&[
        (tricky_src.clone(), tricky_dst.clone()),
        ("/run/stage-2".into(), "/etc/pam.d/passwd".into()),
    ]);
    assert_eq!(args.len(), 9);
    assert_eq!(args[5], tricky_src);
    assert_eq!(args[6], tricky_dst);
    assert_eq!(args[7], "/run/stage-2");
    assert_eq!(args[8], "/etc/pam.d/passwd");

    // Paths containing newlines, tabs, and backslashes must also remain intact as raw argv entries.
    let weird_src = "/run/user/1000/line1\nline2\t\\esc".to_string();
    let weird_dst = "/etc/pam.d/greetd.bak\\1".to_string();
    let weird_args = build_polkit_pam_install_args(&[(weird_src.clone(), weird_dst.clone())]);
    assert_eq!(weird_args.len(), 7);
    assert_eq!(weird_args[5], weird_src);
    assert_eq!(weird_args[6], weird_dst);
}

#[test]
fn pam_rule_parser_handles_crlf_auto_start_lookalikes_and_unicode_comments() {
    // CRLF line endings must parse identically to LF for auth, session, and password rules.
    let crlf = "auth optional pam_gnome_keyring.so\r\nsession optional pam_gnome_keyring.so auto_start\r\npassword optional /usr/lib/security/pam_gnome_keyring.so # sync\r\n";
    assert!(pam_text_has_keyring_rule(crlf, "auth", false));
    assert!(pam_text_has_keyring_rule(crlf, "session", true));
    assert!(pam_text_has_keyring_rule(crlf, "password", false));

    // Patchers handle CRLF inputs idempotently without losing existing rules.
    let crlf_base = "auth include system-local-login\r\nsession include system-local-login\r\n";
    let g_once = render_greetd_pam_with_keyring(crlf_base).unwrap();
    let g_twice = render_greetd_pam_with_keyring(&g_once).unwrap();
    assert_eq!(g_once, g_twice);
    assert!(pam_text_has_keyring_rule(&g_once, "auth", false));
    assert!(pam_text_has_keyring_rule(&g_once, "session", true));

    // `auto_start` lookalike tokens must not satisfy `require_auto_start = true`.
    for fake_arg in [
        "session optional pam_gnome_keyring.so auto_start_extra\n",
        "session optional pam_gnome_keyring.so no_auto_start\n",
        "session optional pam_gnome_keyring.so auto_start=1\n",
        "session optional pam_gnome_keyring.so only_if=login # auto_start\n",
    ] {
        assert!(
            pam_text_has_keyring_rule(fake_arg, "session", false),
            "module itself is valid in {fake_arg:?}"
        );
        assert!(
            !pam_text_has_keyring_rule(fake_arg, "session", true),
            "lookalike must not satisfy auto_start in {fake_arg:?}"
        );
    }

    // Comments indented with Unicode whitespace must still be ignored.
    for ws in ['\u{00A0}', '\u{2003}', '\u{3000}'] {
        let commented = format!("{ws}# auth optional pam_gnome_keyring.so\n");
        assert!(
            !pam_text_has_keyring_rule(&commented, "auth", false),
            "Unicode-indented comment U+{:04X} must be ignored",
            ws as u32
        );
    }

    // The greeter isolation template must never load pam_gnome_keyring.so in any PAM phase.
    assert!(!pam_text_has_keyring_rule(GREETD_GREETER_PAM_TEMPLATE, "auth", false));
    assert!(!pam_text_has_keyring_rule(GREETD_GREETER_PAM_TEMPLATE, "session", false));
    assert!(!pam_text_has_keyring_rule(GREETD_GREETER_PAM_TEMPLATE, "password", false));
}
