//! Unit tests for `config_manager::validators` (NUL guards, interior quotes, TOML multiline, diff).

use super::*;

fn validate_modules_load_text(text:&str)->Result<(),String> {
    niridesk_config::kernel_modules::validate_load(None,Some(text))
}

fn validate_modprobe_blacklist_text(text:&str)->Result<(),String> {
    niridesk_config::kernel_modules::validate_blacklist(None,Some(text))
}

#[test]
fn validators_reject_nul_bytes_and_interior_quotes() {
    assert!(validate_jsonc_text("{\"a\":1}\0").is_err());
    assert!(validate_spa_json_text("context.properties = { }\0").is_err());
    assert!(validate_toml_or_ini("a = 1\0", true).is_err());
    assert!(validate_ini_or_conf_text("a = 1\0").is_err());
    assert!(validate_modules_load_text("ntsync\0").is_err());
    assert!(validate_modprobe_blacklist_text("blacklist pcspkr\0").is_err());

    assert!(validate_user_env_dropin_text("FOO=\"a\" \"b\"\n").is_err());
    assert!(validate_user_env_dropin_text("FOO='a' 'b'\n").is_err());
    assert!(validate_proxy_env_dropin_text("NO_PROXY=\"localhost\" \"evil\"\n").is_err());
    assert!(validate_user_env_dropin_text("FOO=\"hello \\\"world\\\"\"\n").is_ok());
}

#[test]
fn strict_toml_handles_multiline_strings_with_quotes_and_brackets() {
    assert!(validate_toml_or_ini("desc = \"\"\"hello \" [\"\"\"\n", true).is_ok());
    assert!(
        validate_toml_or_ini(
            "[section]\nbody = \"\"\"\n[not a header\n{unclosed\n\"\"\"\nok = true\n",
            true
        )
        .is_ok()
    );
    assert!(validate_toml_or_ini("desc = \"\"\"unclosed\n", true).is_err());
    assert!(validate_toml_or_ini("arr = [1, 2\n", true).is_err());
}

#[test]
fn unified_diff_reports_trailing_newline_only_change() {
    let diff = generate_unified_diff("a\n", "a", "demo.conf");
    assert!(!diff.is_empty());
    assert!(diff.contains("-a\n"));
    assert!(diff.contains("+a\n"));
    assert!(diff.contains("\\ No newline at end of file"));

    let reverse = generate_unified_diff("a", "a\n", "demo.conf");
    assert!(reverse.contains("\\ No newline at end of file"));
}

use std::env;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::text_sanitize::{is_bidi_or_invisible_format, sanitize_single_line, strip_bidi_and_controls};
use crate::window_rules::{escape_kdl_string, validate_window_rule_regex};
use crate::workspaces_config::{
    NAMED_WORKSPACES_BEGIN_MARKER, NAMED_WORKSPACES_END_MARKER, validate_workspaces_kdl_text,
};

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const CANONICAL_18_NON_ASCII_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

struct LocalTempDir(PathBuf);

impl LocalTempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for LocalTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn jsonc_validator_handles_comments_trailing_commas_escapes_and_errors() {
    let valid = r#"{
        // line comment with "quote" and /* fake block
        "url": "https://example.com//keep/*not-comment*/,}",
        "escaped": "quote\"//still-string",
        "after_bs": "slash\\", // comment after escaped backslash
        /* multiline
           block comment */
        "arr": [1, 2, 3, ],
        "obj": { "k": true, },
    }"#;
    assert!(validate_jsonc_text(valid).is_ok());

    for bad in [
        "",
        "// only comment\n",
        "{\"a\": 1 /* unclosed",
        "{\"a\": 1 /* *",
        "[1, ,]",
        "{\"a\": \"x\0y\"}",
        "// comment with \0 nul\n{}",
    ] {
        assert!(validate_jsonc_text(bad).is_err(), "expected JSONC err for {bad:?}");
    }
}

#[test]
fn spa_json_validator_handles_nesting_comments_escapes_and_errors() {
    let valid = r#"
    # comment with unbalanced { [ "
    context.properties = {
        default.clock.rate = 48000
        note = "braces { } [ ] and \"escaped\" slash \\" # trailing comment
        arr = [ { a = 1 } { b = 2 } ]
    }
    "#;
    assert!(validate_spa_json_text(valid).is_ok());

    for bad in [
        "}\n",
        "]\n",
        "context = { a = 1\n",
        "arr = [ 1 2\n",
        "s = \"unclosed\n",
        "s = \"escaped quote\\\"\n",
        "k = { }\0",
    ] {
        assert!(validate_spa_json_text(bad).is_err(), "expected SPA-JSON err for {bad:?}");
    }
}

#[test]
fn strict_toml_multiline_single_quotes_escapes_containers_and_errors() {
    for ok in [
        "lit = '''\n\"\"\"\n[not header\n{unclosed\n# keep\n\\raw\n'''\nok = true\n",
        "esc = \"\"\"keep \\\"\"\" inside\"\"\"\n",
        "bs = \"\"\"end with slash\\\\\"\"\"\n",
        "cont = \"\"\"\nline1\\\nline2\n\"\"\"\n",
        "[[items]]\nname = \"a\"\n",
        "[section] # inline comment\narr = [\n  1,\n  2,\n]\ntbl = {\n  a = 1,\n}\n",
    ] {
        assert!(validate_toml_or_ini(ok, true).is_ok(), "expected TOML ok for:\n{ok}");
    }

    for bad in [
        "lit = '''unclosed\n",
        "[[]]\n",
        "[[items]\n",
        "[]\n",
        "[unclosed\n",
        "tbl = { a = 1\n",
        "arr = 1 ]\n",
        "tbl = 1 }\n",
        "s = \"unclosed\n",
        "s = 'unclosed\n",
        "bareword\n",
        "\"a=b\"\n",
        "= 1\n",
        "a = 1\0",
    ] {
        assert!(validate_toml_or_ini(bad, true).is_err(), "expected TOML err for:\n{bad}");
    }
}

#[test]
fn ini_or_conf_validator_allows_apostrophes_and_rejects_bad_quotes_and_headers() {
    for ok in [
        "Name=Selandia's Profile\n",
        "Val=\"a # b ; c\" # trailing comment\n",
        "Esc=\"a \\\"b\\\"\"\n",
        "; full-line semicolon comment\nflag_only_key\n[section]\n",
    ] {
        assert!(validate_ini_or_conf_text(ok).is_ok(), "expected INI ok for:\n{ok}");
    }

    for bad in [
        "Val=\"unclosed\n",
        "[unclosed\n",
        "[]\n",
        "= missing_key\n",
        "a = 1\0",
    ] {
        assert!(validate_ini_or_conf_text(bad).is_err(), "expected INI err for:\n{bad}");
    }
}

#[test]
fn user_env_dropin_validator_checks_keys_quotes_escapes_controls_and_bidi() {
    for ok in [
        "# comment\n\nFOO=bar\n",
        "FOO='hello \"world\"'\n",
        "FOO=\"it's fine\"\n",
        "FOO=\"trail\\\\\"\n",
    ] {
        assert!(validate_user_env_dropin_text(ok).is_ok(), "expected user env ok for:\n{ok}");
    }

    let long_key = format!("{}=1\n", "A".repeat(65));
    for bad in [
        "missing_equals\n",
        "lower=1\n",
        "1DIGIT=1\n",
        "A-B=1\n",
        long_key.as_str(),
        "FOO=\"unclosed\n",
        "FOO=\"trailing\\\"\n",
        "FOO='unclosed\n",
        "FOO=\"\n",
        "FOO='\n",
        "FOO=a\"b\n",
        "FOO=a'b\n",
        "FOO=\"\"\n",
        "FOO=''\n",
        "FOO=\"a\x07b\"\n",
        "FOO=\"a\u{202E}b\"\n",
        "FOO=\"a\u{FEFF}b\"\n",
        "FOO=1\0",
    ] {
        assert!(validate_user_env_dropin_text(bad).is_err(), "expected user env err for:\n{bad:?}");
    }
}

#[test]
fn proxy_env_dropin_validator_enforces_url_no_proxy_quote_and_bidi_guards() {
    let valid = "\
# proxy drop-in
http_proxy=http://127.0.0.1:7890
HTTPS_PROXY=\"socks5h://[::1]:1080\"
ALL_PROXY='socks5://user:pass@proxy.local:1080'
NO_PROXY=\"localhost,127.0.0.1,.example.com,10.0.0.0/8,::1/128,[::1]\"
HTTP_PROXY=\"\"
";
    assert!(validate_proxy_env_dropin_text(valid).is_ok());

    let long_key = format!("{}=x\n", "P".repeat(65));
    for bad in [
        "missing_eq\n",
        "1KEY=val\n",
        long_key.as_str(),
        "OTHER=\"\"\n",
        "OTHER=\"a\x07b\"\n",
        "HTTP_PROXY=ftp://127.0.0.1:21\n",
        "HTTP_PROXY=http://127.0.0.1\n",
        "HTTP_PROXY=http://127.0.0.1:0\n",
        "HTTP_PROXY=http://127.0.0.1:65536\n",
        "HTTP_PROXY=http://127.0.0.1:8080/path\n",
        "HTTP_PROXY=http://127.0.0.1:8080?q=1\n",
        "HTTP_PROXY=http://127.0.0.1:8080$HOME\n",
        "HTTP_PROXY=\"http://127.0.0.1:8080\u{202E}\"\n",
        "NO_PROXY=\"a,,b\"\n",
        "NO_PROXY=\".127.0.0.1\"\n",
        "NO_PROXY=\"host:0\"\n",
        "NO_PROXY=\"10.0.0.0/33\"\n",
        "NO_PROXY=\"::1/129\"\n",
        "HTTP_PROXY=http://127.0.0.1:7890\0",
    ] {
        assert!(validate_proxy_env_dropin_text(bad).is_err(), "expected proxy err for:\n{bad:?}");
    }
}

#[test]
fn kernel_module_validators_protect_critical_modules_and_check_directives() {
    assert!(validate_modules_load_text("# comment\n; alt\nntsync\ni2c-dev\nkvm_intel\n").is_ok());
    let long_mod = format!("{}\n", "m".repeat(65));
    for bad in ["-leading\n", "a/b\n", "a b\n", long_mod.as_str(), "ntsync\0"] {
        assert!(validate_modules_load_text(bad).is_err(), "expected modules-load err for {bad:?}");
    }

    let unsafe_mp = "\
# modprobe rules
blacklist pcspkr # mute beep
install snd /bin/true
remove foo /bin/true
options i915 enable_guc=3
alias a b
softdep a pre: b
weakdep a post: b
";
    assert!(validate_modprobe_blacklist_text(unsafe_mp).is_err());
    assert!(validate_modprobe_blacklist_text("blacklist pcspkr # mute beep\n").is_ok());

    for bad in [
        "blacklist\n",
        "blacklist pcspkr extra\n",
        "blacklist ext4\n",
        "blacklist btrfs\n",
        "blacklist nvme_core\n",
        "blacklist nvme-core\n",
        "blacklist xhci_hcd\n",
        "blacklist xhci-hcd\n",
        "blacklist usbhid\n",
        "blacklist evdev\n",
        "blacklist atkbd\n",
        "install snd\n",
        "install nvme /bin/true\n",
        "remove foo\n",
        "remove ext4 /bin/true\n",
        "options i915\n",
        "options -bad x=1\n",
        "alias a\n",
        "softdep a\n",
        "weakdep a\n",
        "bogus foo\n",
        "blacklist pcspkr\0",
    ] {
        assert!(validate_modprobe_blacklist_text(bad).is_err(), "expected modprobe err for {bad:?}");
    }
}

#[test]
fn kdl_breakout_escaping_workspace_markers_and_bidi_stripping() {
    // Quote, brace, backslash, and whitespace escapes block KDL literal breakouts.
    assert_eq!(escape_kdl_string("a\" } spawn \"evil"), "a\\\" } spawn \\\"evil");
    assert_eq!(escape_kdl_string("a\\\""), "a\\\\\\\"");
    assert_eq!(escape_kdl_string("l1\nl2\r\tl3"), "l1\\nl2\\r\\tl3");

    let mut hostile = String::from("ok");
    hostile.extend(CANONICAL_17_BIDI);
    hostile.push_str("\x00\x07\x1b\x7f\u{0085}end");
    assert_eq!(escape_kdl_string(&hostile), "okend");
    assert_eq!(strip_bidi_and_controls(&hostile, 64), "okend");
    assert_eq!(sanitize_single_line(&hostile, 64), "ok end");
    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi code point {ch:?}");
    }

    for bad_rx in ["a\0b", "a\nb", "a\rb", "a\x07b", "a\u{202E}b", "a\u{2066}b", "a\u{FEFF}b"] {
        assert!(validate_window_rule_regex(bad_rx).is_err(), "regex should reject {bad_rx:?}");
    }

    let valid_ws = format!(
        "{NAMED_WORKSPACES_BEGIN_MARKER}\nworkspace \"main\"\n{NAMED_WORKSPACES_END_MARKER}\n"
    );
    assert!(validate_workspaces_kdl_text(&valid_ws).is_ok());

    for bad_ws in [
        format!("{NAMED_WORKSPACES_BEGIN_MARKER}\n{NAMED_WORKSPACES_BEGIN_MARKER}\n"),
        format!("{NAMED_WORKSPACES_END_MARKER}\n"),
        format!("{NAMED_WORKSPACES_BEGIN_MARKER}\n{NAMED_WORKSPACES_END_MARKER}\n{NAMED_WORKSPACES_END_MARKER}\n"),
        format!("{NAMED_WORKSPACES_BEGIN_MARKER}\nworkspace \"main\"\n"),
        "workspace \"bad\u{202E}name\"\n".to_string(),
        "workspace \"bad\x07name\"\n".to_string(),
        "workspace \"line1\\nline2\"\n".to_string(),
    ] {
        assert!(validate_workspaces_kdl_text(&bad_ws).is_err(), "workspaces KDL should reject:\n{bad_ws}");
    }
}

#[test]
fn unified_diff_handles_equal_empty_multiline_newline_and_large_fallback() {
    assert_eq!(generate_unified_diff("a\n", "a\n", "same.conf"), "");
    assert_eq!(generate_unified_diff("", "", "empty.conf"), "");

    let added = generate_unified_diff("", "hello\n", "add.conf");
    assert!(added.contains("--- a/add.conf\n+++ b/add.conf\n"));
    assert!(added.contains("+hello\n"));
    let removed = generate_unified_diff("hello\n", "", "rem.conf");
    assert!(removed.contains("-hello\n"));

    let multi = generate_unified_diff("l1\nl2\nl3\nl4\n", "l1\nl2\nl3\nl4", "nl.conf");
    assert!(multi.contains(" l2\n l3\n-l4\n+l4\n\\ No newline at end of file\n"));

    // Exceeds 250_000 DP cells (510 * 510 = 260_100) without hitting 2_000-line cap.
    let old_mid: String = (0..510).map(|i| format!("old-{i}\n")).collect();
    let new_mid: String = (0..510).map(|i| format!("new-{i}\n")).collect();
    let fallback = generate_unified_diff(&old_mid, &new_mid, "big.conf");
    assert!(fallback.contains("-old-509\n"));
    assert!(fallback.contains("+new-509\n"));
    assert!(!fallback.contains("truncated"));

    // Exceeds 2_000-line per-side fallback cap.
    let old_huge: String = (0..2_005).map(|i| format!("o-{i}\n")).collect();
    let new_huge: String = (0..2_005).map(|i| format!("n-{i}\n")).collect();
    let trunc = generate_unified_diff(&old_huge, &new_huge, "huge.conf");
    assert!(trunc.contains("-... (5 more removed lines truncated)\n"));
    assert!(trunc.contains("+... (5 more added lines truncated)\n"));
}

#[test]
fn staged_polkit_file_validator_enforces_regular_non_symlink_0600() {
    let tmp = LocalTempDir::new("niridesk-polkit-stage-test");
    let ok_file = tmp.path().join("ok.conf");
    fs::write(&ok_file, "ok = 1\n").expect("write ok file");
    fs::set_permissions(&ok_file, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    assert!(validate_staged_polkit_file(&ok_file).is_ok());

    for bad_mode in [0o644, 0o400, 0o666] {
        let f = tmp.path().join(format!("mode-{bad_mode:o}.conf"));
        fs::write(&f, "x\n").expect("write mode file");
        fs::set_permissions(&f, fs::Permissions::from_mode(bad_mode)).expect("chmod");
        assert!(validate_staged_polkit_file(&f).is_err(), "mode {bad_mode:o} should fail");
    }

    let sym = tmp.path().join("sym.conf");
    symlink(&ok_file, &sym).expect("create symlink");
    assert!(validate_staged_polkit_file(&sym).is_err());

    let dir = tmp.path().join("sub");
    fs::create_dir_all(&dir).expect("create subdir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o600)).expect("chmod dir");
    assert!(validate_staged_polkit_file(&dir).is_err());

    assert!(validate_staged_polkit_file(&tmp.path().join("nonexistent.conf")).is_err());
}

#[test]
fn env_dropin_validators_exhaust_17_bidi_65_controls_and_18_unicode_ws() {
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(CANONICAL_17_BIDI.len(), 17);
    assert_eq!(CANONICAL_18_NON_ASCII_WS.len(), 18);

    // Exact 64-byte POSIX env key boundary passes for both drop-in validators.
    let key_64 = "A".repeat(64);
    assert!(validate_user_env_dropin_text(&format!("{key_64}=ok\n")).is_ok());
    assert!(validate_proxy_env_dropin_text(&format!("{key_64}=ok\n")).is_ok());

    for ch in CANONICAL_17_BIDI {
        let user_line = format!("FOO=\"a{ch}b\"\n");
        assert!(validate_user_env_dropin_text(&user_line).is_err(), "user env bidi {ch:?}");
        let proxy_url_line = format!("HTTP_PROXY=\"http://127.0.0.1:7890{ch}\"\n");
        assert!(validate_proxy_env_dropin_text(&proxy_url_line).is_err(), "proxy url bidi {ch:?}");
        let other_proxy_line = format!("OTHER=\"a{ch}b\"\n");
        assert!(validate_proxy_env_dropin_text(&other_proxy_line).is_err(), "proxy other bidi {ch:?}");
    }

    for ch in controls {
        let user_line = format!("FOO=\"a{ch}b\"\n");
        assert!(validate_user_env_dropin_text(&user_line).is_err(), "user env ctrl {ch:?}");
        let other_proxy_line = format!("OTHER=\"a{ch}b\"\n");
        assert!(validate_proxy_env_dropin_text(&other_proxy_line).is_err(), "proxy other ctrl {ch:?}");
        let proxy_url_line = format!("HTTP_PROXY=\"http://127.0.0.1:7890{ch}\"\n");
        assert!(validate_proxy_env_dropin_text(&proxy_url_line).is_err(), "proxy url ctrl {ch:?}");
    }

    for ch in CANONICAL_18_NON_ASCII_WS {
        let ws_only = format!("FOO=\"{ch}\"\n");
        assert!(validate_user_env_dropin_text(&ws_only).is_err(), "user env ws-only {ch:?}");
        let proxy_ws_only = format!("OTHER=\"{ch}\"\n");
        assert!(validate_proxy_env_dropin_text(&proxy_ws_only).is_ok(), "proxy other ws-only {ch:?}");
        let proxy_ws_url = format!("HTTP_PROXY=\"http://127.0.0.1:7890{ch}x\"\n");
        assert!(validate_proxy_env_dropin_text(&proxy_ws_url).is_err(), "proxy url ws {ch:?}");
    }

    // All lowercase proxy keys and trailing slashes are supported.
    assert!(validate_proxy_env_dropin_text(
        "http_proxy=http://127.0.0.1:8080/\nhttps_proxy=https://127.0.0.1:8443\nftp_proxy=http://127.0.0.1:2121\nno_proxy=localhost\n"
    ).is_ok());
}

#[test]
fn structured_validators_edge_cases_and_documented_quirks() {
    // JSONC: comments, empty containers, and C0 control bytes inside JSON strings.
    assert!(validate_jsonc_text("{}").is_ok());
    assert!(validate_jsonc_text("[]").is_ok());
    assert!(validate_jsonc_text("{\"a\":1 /* line1\nline2 */ ,}").is_ok());
    assert!(validate_jsonc_text("{\"a\":\"x\x07y\"}").is_err());
    assert!(validate_jsonc_text("{\"a\":\"unclosed}").is_err());

    // PipeWire SPA-JSON: empty/comment-only, `#` inside quotes, trailing escaped backslash.
    assert!(validate_spa_json_text("").is_ok());
    assert!(validate_spa_json_text("# only comment { [\n").is_ok());
    assert!(validate_spa_json_text("k = \"keep # inside quotes\" # trailing\n").is_ok());
    assert!(validate_spa_json_text("k = \"slash\\\\\"\n").is_ok());

    // Strict TOML: empty, single-line triple quotes, and dotted section headers.
    assert!(validate_toml_or_ini("", true).is_ok());
    assert!(validate_toml_or_ini("a = \"\"\"inline\"\"\"\n[sec.sub]\n[[arr.tbl]]\n", true).is_ok());
    assert!(validate_toml_or_ini("[a.\"b]c\"]\n", true).is_ok());
    assert!(validate_toml_or_ini("[a] [b]\n", true).is_err());
    assert!(validate_toml_or_ini("[[a]] [[b]]\n", true).is_err());
    // Literal apostrophes inside unquoted words do not enter `in_sq`, so inline `#` comments strip.
    assert!(validate_ini_or_conf_text("Name=It's fine # comment\n").is_ok());
    assert!(validate_ini_or_conf_text("Name=It's fine # \"unclosed\n").is_ok());
    assert!(validate_ini_or_conf_text("Name='keep # inside' # \"unclosed\n").is_ok());
}

#[test]
fn kernel_module_and_kdl_validators_exhaust_unicode_classes_and_boundaries() {
    let mod_64 = "m".repeat(64);
    assert!(validate_modules_load_text(&format!("{mod_64}\n")).is_err());
    assert!(validate_modules_load_text(&"m".repeat(55)).is_ok());

    let controls = all_65_controls();
    for ch in CANONICAL_17_BIDI {
        assert!(validate_modules_load_text(&format!("nt{ch}sync\n")).is_err(), "mod bidi {ch:?}");
        assert!(validate_window_rule_regex(&format!("a{ch}b")).is_err(), "rx bidi {ch:?}");
        assert_eq!(escape_kdl_string(&format!("x{ch}y")), "xy");
        assert_eq!(strip_bidi_and_controls(&format!("x{ch}y"), 8), "xy");
        assert_eq!(sanitize_single_line(&format!("x{ch}y"), 8), "xy");
    }
    for ch in controls {
        if ch == '\n' {
            // `str::lines()` splits `\n` into two valid module-name lines ("nt" and "sync").
            assert!(validate_modules_load_text(&format!("nt{ch}sync\n")).is_ok());
        } else {
            assert!(validate_modules_load_text(&format!("nt{ch}sync\n")).is_err(), "mod ctrl {ch:?}");
        }
        assert!(validate_window_rule_regex(&format!("a{ch}b")).is_err(), "rx ctrl {ch:?}");
        let expected_single = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "x y"
        } else {
            "xy"
        };
        assert_eq!(sanitize_single_line(&format!("x{ch}y"), 8), expected_single, "single ctrl {ch:?}");
    }
    for ch in CANONICAL_18_NON_ASCII_WS {
        // System parsers do not share Unicode trimming rules. Fail closed.
        assert!(validate_modules_load_text(&format!("{ch}\n")).is_err(), "mod ws-blank {ch:?}");
        assert!(validate_modules_load_text(&format!("nt{ch}sync\n")).is_err(), "mod ws-mid {ch:?}");
        assert_eq!(sanitize_single_line(&format!("x{ch}y"), 8), "x y", "single ws {ch:?}");
    }

    // `generate_unified_diff` DP ceiling boundary: 500*500 == 250_000 (DP), 501*500 == 250_500 (fallback).
    let old_500: String = (0..500).map(|i| format!("a-{i}\n")).collect();
    let new_500: String = (0..500).map(|i| if i == 250 { "SHARED\n".into() } else { format!("b-{i}\n") }).collect();
    let dp_diff = generate_unified_diff(&old_500, &new_500, "dp.conf");
    assert!(dp_diff.contains("-a-499\n") && dp_diff.contains("+b-499\n"));

    let old_501: String = (0..501).map(|i| format!("a-{i}\n")).collect();
    let fb_diff = generate_unified_diff(&old_501, &new_500, "fb.conf");
    assert!(fb_diff.contains("-a-500\n") && fb_diff.contains("+b-499\n"));
}
