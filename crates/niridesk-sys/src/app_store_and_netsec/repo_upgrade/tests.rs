//! Focused Unit Tests for `app_store_and_netsec::repo_upgrade` Hardening.
//!
//! - **What this file owns**: Deterministic pure-Rust unit tests covering:
//!   - canonical 17 Bidi/invisible + 65 C0/DEL/C1 + 25 Unicode whitespace matrices,
//!   - query/package validation, dot/dash prefix, UTF-8 byte bounds, and dedup/batch-cap guards,
//!   - 38-entry `PROTECTED_CORE_PACKAGES` guard and `--` end-of-options Polkit arg builders,
//!   - ANSI CSI/OSC stripping, whitespace-first Bidi sanitization, `sanitize_append_description`,
//!     and UTF-8-boundary-clamped `format_output_tail`,
//!   - `parse_pacman_ss_output` header/repo/CRLF/cap matrices.
//! - **Explicitly does NOT touch**: prod code, host `/var/lib/pacman`, network repos, `pkexec`,
//!   `env::set_var`, or hardcoded host paths.
//! - **Real prod notes documented via `NOTE:` comments below**:
//!   1. `validate_arch_search_query` calls `query.trim()` before checking `char::is_control()`, so
//!      leading/trailing control-whitespace (`\t`, `\n`, `\r`, `\x0B`, `\x0C`, `\u{0085}`) passes.
//!   2. `validate_arch_package_name` rejects leading `-` and `.` but permits leading `@`, `_`, `+`.

use std::collections::HashSet;

use crate::app_store_and_netsec::strip_ansi_escapes;
use crate::system_ops::SystemOpsError;

use super::guard::{
    MAX_PACKAGE_NAME_LEN, MAX_PACKAGES_PER_OP, MAX_SEARCH_QUERY_BYTES, MAX_SEARCH_TERMS,
    PROTECTED_CORE_PACKAGES, build_polkit_install_packages_args,
    build_polkit_snapper_pre_upgrade_args, build_polkit_system_upgrade_args,
    build_polkit_uninstall_packages_args, build_search_args, is_protected_core_package,
    validate_arch_package_name, validate_arch_search_query,
};
use super::sanitize::{
    MAX_DESCRIPTION_CHARS, MAX_OUTPUT_TAIL_BYTES, MAX_OUTPUT_TAIL_LINES, MAX_SNAPSHOT_ID_CHARS,
    MAX_VERSION_CHARS, format_output_tail, sanitize_append_description, sanitize_single_line,
};
use super::search::{MAX_SEARCH_RESULTS, parse_pacman_ss_output};

type ValidationResult<T> = Result<T, SystemOpsError>;
type TailCase = (&'static [u8], &'static [u8], &'static str);

const BIDI_INVISIBLE_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_25: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    '\u{3000}',
];

const C0_DEL_C1_COUNT: usize = 32 + 1 + 32;

const _: () = {
    assert!(MAX_SEARCH_QUERY_BYTES == 128);
    assert!(MAX_SEARCH_TERMS == 16);
    assert!(MAX_PACKAGE_NAME_LEN == 128);
    assert!(MAX_PACKAGES_PER_OP == 128);
    assert!(PROTECTED_CORE_PACKAGES.len() == 38);
    assert!(MAX_VERSION_CHARS == 64);
    assert!(MAX_DESCRIPTION_CHARS == 512);
    assert!(MAX_SNAPSHOT_ID_CHARS == 64);
    assert!(MAX_OUTPUT_TAIL_LINES == 32);
    assert!(MAX_OUTPUT_TAIL_BYTES == 4096);
    assert!(MAX_SEARCH_RESULTS == 500);
    assert!(BIDI_INVISIBLE_17.len() == 17);
    assert!(UNICODE_WS_25.len() == 25);
    assert!(C0_DEL_C1_COUNT == 65);
};

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(C0_DEL_C1_COUNT);
    out.extend('\u{0000}'..='\u{001F}');
    out.push('\u{007F}');
    out.extend('\u{0080}'..='\u{009F}');
    assert_eq!(out.len(), C0_DEL_C1_COUNT);
    out
}

#[test]
fn search_query_validation_bidi_control_unicode_ws_and_bounds() {
    // All 17 canonical Bidi/invisible format chars rejected both leading and embedded.
    for ch in BIDI_INVISIBLE_17 {
        assert!(
            validate_arch_search_query(&format!("{ch}ripgrep")).is_err(),
            "leading Bidi/format U+{:04X} must be rejected",
            ch as u32
        );
        assert!(
            validate_arch_search_query(&format!("fire{ch}fox")).is_err(),
            "embedded Bidi/format U+{:04X} must be rejected",
            ch as u32
        );
    }

    // All 65 C0/DEL/C1 control characters: embedded controls always fail; non-whitespace edge
    // controls always fail.
    for ch in c0_del_c1_chars() {
        assert!(
            validate_arch_search_query(&format!("foo{ch}bar")).is_err(),
            "embedded control U+{:04X} must be rejected",
            ch as u32
        );
        if !ch.is_whitespace() {
            assert!(
                validate_arch_search_query(&format!("{ch}firefox")).is_err(),
                "leading non-ws control U+{:04X} must be rejected",
                ch as u32
            );
        } else {
            // NOTE: `validate_arch_search_query` trims `query` before checking `is_control()`,
            // so leading/trailing `\t`, `\n`, `\r`, `\x0B`, `\x0C`, and C1 NEL `\u{0085}` pass.
            let res: ValidationResult<Vec<String>> =
                validate_arch_search_query(&format!("{ch}firefox{ch}"));
            assert_eq!(res.expect("current trim behavior"), vec!["firefox"]);
        }
    }

    // All 25 Unicode whitespace chars: solo rejected; non-control whitespace splits terms.
    for ch in UNICODE_WS_25 {
        assert!(validate_arch_search_query(&ch.to_string()).is_err());
        if !ch.is_control() {
            assert_eq!(
                validate_arch_search_query(&format!("alpha{ch}beta")).expect("ws split"),
                vec!["alpha", "beta"]
            );
        }
    }

    // Byte-length & UTF-8 boundary checks (128 bytes max, NOT chars).
    let ascii_128 = "a".repeat(MAX_SEARCH_QUERY_BYTES);
    let ascii_129 = "a".repeat(MAX_SEARCH_QUERY_BYTES + 1);
    assert!(validate_arch_search_query(&ascii_128).is_ok());
    assert!(validate_arch_search_query(&ascii_129).is_err());
    let utf8_126 = "汉".repeat(42);
    let utf8_129 = "汉".repeat(43);
    assert_eq!(utf8_126.len(), 126);
    assert_eq!(utf8_129.len(), 129);
    assert!(validate_arch_search_query(&utf8_126).is_ok());
    assert!(validate_arch_search_query(&utf8_129).is_err());

    // Term count ceiling (16 OK, 17 rejected).
    let exact_terms = vec!["pkg"; MAX_SEARCH_TERMS].join(" ");
    let too_many_terms = vec!["pkg"; MAX_SEARCH_TERMS + 1].join(" ");
    assert_eq!(
        validate_arch_search_query(&exact_terms).expect("16 terms ok").len(),
        MAX_SEARCH_TERMS
    );
    assert!(validate_arch_search_query(&too_many_terms).is_err());

    // Leading dash rejected on first or any subsequent term.
    for bad in ["-", "--", "-Syu", "foo -Syu", "foo --hook=bar", "foo -"] {
        assert!(
            validate_arch_search_query(bad).is_err(),
            "dash term {bad:?} must be rejected"
        );
    }

    let valid_terms = validate_arch_search_query("wayland   bar").expect("valid query");
    assert_eq!(
        build_search_args(&valid_terms),
        vec!["-Ss", "--color", "never", "--", "wayland", "bar"]
    );
}

#[test]
fn package_name_validation_full_matrix() {
    let max_name = "a".repeat(MAX_PACKAGE_NAME_LEN);
    let over_name = "a".repeat(MAX_PACKAGE_NAME_LEN + 1);
    for ok in [
        "a",
        "0",
        "gtk+3",
        "python-foo_bar.baz@1",
        "0ad",
        "7zip",
        max_name.as_str(),
    ] {
        assert!(validate_arch_package_name(ok).is_ok(), "expected ok for {ok:?}");
    }
    // NOTE: `validate_arch_package_name` only blocks leading `-` and `.`; `@`, `_`, `+` pass.
    for quirky_ok in ["@pkg", "_pkg", "+pkg"] {
        assert!(validate_arch_package_name(quirky_ok).is_ok());
    }

    for bad in [
        "",
        over_name.as_str(),
        "-",
        "-Syu",
        "--needed",
        ".",
        "..",
        ".hidden",
        ".foo-bar",
        "Firefox",
        "../etc/passwd",
        "extra/ripgrep",
        "a\\b",
        "pkg;id",
        "pkg|cat",
        "pkg&bg",
        "pkg$HOME",
        "pkg`id`",
        "pkg*",
        "pkg?",
        "pkg:1",
        "pkg'x",
        "pkg\"x",
        "pkg(x)",
        "软件包",
    ] {
        assert!(
            validate_arch_package_name(bad).is_err(),
            "expected err for {bad:?}"
        );
    }

    for ch in BIDI_INVISIBLE_17 {
        assert!(validate_arch_package_name(&format!("a{ch}b")).is_err());
    }
    for ch in c0_del_c1_chars() {
        assert!(validate_arch_package_name(&format!("a{ch}b")).is_err());
    }
    for ch in UNICODE_WS_25 {
        assert!(validate_arch_package_name(&format!("a{ch}b")).is_err());
    }
}

#[test]
fn protected_core_guard_dedup_and_polkit_arg_builders() {
    let mut seen = HashSet::new();
    for &pkg in PROTECTED_CORE_PACKAGES {
        assert!(seen.insert(pkg), "duplicate protected package: {pkg}");
        assert!(validate_arch_package_name(pkg).is_ok());
        assert!(is_protected_core_package(pkg));
        assert!(matches!(
            build_polkit_uninstall_packages_args(&[pkg.to_string()]),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            build_polkit_uninstall_packages_args(&["ripgrep".into(), pkg.to_string()]),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }
    assert_eq!(seen.len(), 38);

    // `is_protected_core_package` trims whitespace and is case-sensitive.
    assert!(is_protected_core_package("  linux  "));
    assert!(is_protected_core_package("systemd\n"));
    assert!(!is_protected_core_package("Linux"));
    assert!(!is_protected_core_package("linux-custom"));
    assert!(!is_protected_core_package("systemd-boot"));
    assert!(!is_protected_core_package(""));

    // Empty, dedup order, exact cap (128), duplicates beyond 128, and over-cap (129).
    assert!(build_polkit_install_packages_args(&[]).is_err());
    assert!(build_polkit_uninstall_packages_args(&[]).is_err());

    let dedup_in = vec!["fd".into(), "ripgrep".into(), "fd".into(), "bat".into()];
    assert_eq!(
        build_polkit_install_packages_args(&dedup_in).expect("install args"),
        vec![
            "pacman", "-Syu", "--needed", "--noconfirm", "--", "fd", "ripgrep", "bat"
        ]
    );
    assert_eq!(
        build_polkit_uninstall_packages_args(&dedup_in).expect("remove args"),
        vec!["pacman", "-Rn", "--noconfirm", "--", "fd", "ripgrep", "bat"]
    );

    let many_dups = vec!["ripgrep".to_string(); MAX_PACKAGES_PER_OP + 50];
    assert_eq!(
        build_polkit_install_packages_args(&many_dups).expect("dups collapse"),
        vec!["pacman", "-Syu", "--needed", "--noconfirm", "--", "ripgrep"]
    );

    let exact_batch: Vec<String> = (0..MAX_PACKAGES_PER_OP).map(|i| format!("pkg-{i}")).collect();
    let over_batch: Vec<String> = (0..=MAX_PACKAGES_PER_OP).map(|i| format!("pkg-{i}")).collect();
    assert!(build_polkit_install_packages_args(&exact_batch).is_ok());
    assert!(build_polkit_uninstall_packages_args(&exact_batch).is_ok());
    assert!(build_polkit_install_packages_args(&over_batch).is_err());
    assert!(build_polkit_uninstall_packages_args(&over_batch).is_err());

    // Invalid element after valid/duplicate items must still fail.
    assert!(
        build_polkit_install_packages_args(&["ripgrep".into(), "ripgrep".into(), ".bad".into()])
            .is_err()
    );

    // Snapper & full upgrade builders never emit partial `-Sy` or cascade `-Rns`.
    assert_eq!(
        build_polkit_snapper_pre_upgrade_args(),
        vec![
            "snapper",
            "-c",
            "root",
            "create",
            "--print-number",
            "--description",
            "NiriDesk Studio Pre-Upgrade"
        ]
    );
    assert_eq!(
        build_polkit_system_upgrade_args(),
        vec!["pacman", "-Syu", "--noconfirm"]
    );
}

#[test]
fn ansi_bidi_sanitize_append_and_output_tail_matrix() {
    // ANSI CSI & OSC stripping (BEL, ST, and unterminated halt at `\n`).
    assert_eq!(strip_ansi_escapes("plain text"), "plain text");
    assert_eq!(strip_ansi_escapes("\x1b[1;35mextra/\x1b[0m\x1b[2Kpkg"), "extra/pkg");
    assert_eq!(strip_ansi_escapes("a\x1b]8;;https://evil.example\x07b"), "ab");
    assert_eq!(strip_ansi_escapes("a\x1b]0;title\x1b\\b"), "ab");
    assert_eq!(strip_ansi_escapes("a\x1b]8;;unterminated\nnext"), "a\nnext");
    assert_eq!(strip_ansi_escapes("a\x1b[31\nnext"), "a\nnext");

    // `sanitize_single_line`: empty / zero cap, all 17 Bidi, all 65 controls, all 25 ws.
    assert_eq!(sanitize_single_line("abc", 0), "");
    assert_eq!(sanitize_single_line("", 10), "");
    let bidi_blob: String = BIDI_INVISIBLE_17.iter().collect();
    assert_eq!(sanitize_single_line(&format!("a{bidi_blob}b"), 10), "ab");
    for ch in c0_del_c1_chars() {
        let got = sanitize_single_line(&format!("a{ch}b"), 10);
        if ch.is_whitespace() {
            assert_eq!(got, "a b", "ws-control U+{:04X} must separate tokens", ch as u32);
        } else {
            assert_eq!(got, "ab", "control U+{:04X} must drop", ch as u32);
        }
    }
    for ch in UNICODE_WS_25 {
        assert_eq!(sanitize_single_line(&format!("{ch}a{ch}b{ch}"), 10), "a b");
    }
    assert_eq!(sanitize_single_line("一二三四五", 3), "一二三");
    assert_eq!(sanitize_single_line("ab cd", 3), "ab");

    // `sanitize_append_description`: separator budget and zero-op empty/Bidi/ANSI chunks.
    let mut desc = String::new();
    sanitize_append_description(&mut desc, "   \u{202E}\x1b]0;x\x07  ", 6);
    assert!(desc.is_empty());
    sanitize_append_description(&mut desc, "一二", 6);
    assert_eq!(desc, "一二");
    sanitize_append_description(&mut desc, "   \u{200B} ", 6);
    assert_eq!(desc, "一二");
    sanitize_append_description(&mut desc, "三四五六", 6);
    assert_eq!(desc, "一二 三四五");
    assert_eq!(desc.chars().count(), 6);
    sanitize_append_description(&mut desc, "七", 6);
    assert_eq!(desc, "一二 三四五");

    // `format_output_tail`: empty, stdout-only, stderr-only, invalid UTF-8 lossy decoding.
    const BASIC_TAILS: &[TailCase] = &[
        (b"", b"", ""),
        (b"   \n\t\n", b"  ", ""),
        (b"out1\nout2\n", b"", "out1\nout2"),
        (b"", b"err1\nerr2\n", "err1\nerr2"),
        (b"out1\n", b"err1\n", "out1\nerr1"),
        (b"ok\xff\xfeend", b"", "ok\u{FFFD}\u{FFFD}end"),
    ];
    for &(out, err, expected) in BASIC_TAILS {
        assert_eq!(format_output_tail(out, err), expected);
    }

    // Line cap (32) keeps stderr lines and evicts oldest stdout lines.
    let mut raw_out = String::new();
    for i in 0..MAX_OUTPUT_TAIL_LINES {
        raw_out.push_str(&format!("out\t{i}\u{202E}\x07\n"));
    }
    let raw_err = "err\x1b[31m-1\x1b[0m\nerr\x1b]8;;https://evil.example\x07-2\n";
    let capped_lines = format_output_tail(raw_out.as_bytes(), raw_err.as_bytes());
    let lines: Vec<&str> = capped_lines.lines().collect();
    assert_eq!(lines.len(), MAX_OUTPUT_TAIL_LINES);
    assert_eq!(lines[0], "out 2");
    assert_eq!(lines[MAX_OUTPUT_TAIL_LINES - 2], "err-1");
    assert_eq!(lines[MAX_OUTPUT_TAIL_LINES - 1], "err-2");

    // Byte cap (4096) clamps cleanly on UTF-8 boundaries for both 3-byte CJK and 4-byte emoji.
    for ch in ['汉', '🦀'] {
        let big_err = ch.to_string().repeat(2000);
        let tail = format_output_tail(b"", big_err.as_bytes());
        assert!(tail.len() <= MAX_OUTPUT_TAIL_BYTES);
        assert!(!tail.is_empty());
        assert!(tail.chars().all(|c| c == ch));
    }
}

#[test]
fn pacman_ss_parser_full_matrix_and_caps() {
    // Empty, noise, and orphaned indented lines produce nothing.
    assert!(parse_pacman_ss_output("").is_empty());
    assert!(parse_pacman_ss_output("   \n\tindented orphan\n# comment\n").is_empty());

    // CRLF, ANSI-before-CR, missing version, installed variants, AUR case-insensitivity.
    let sample = concat!(
        "\x1b[1;35mcore/\x1b[0m\x1b[1mripgrep\x1b[0m 14.1-1 [Installed: 14.0-1] (extra)\x1b[0m\r\n",
        "    Fast grep\r\n",
        "\t  continued line\r\n",
        "AUR/demo-aur 0.1-1 [installed]\n",
        "    AUR helper test\n",
        "chaotic-aur/demo-no-ver\n",
        "    no version\n",
        "extra/not-inst 1.0-1 [uninstalled]\n",
        "    [installed without close\n",
        " extra/indented-header 1.0-1\n",
        "extra/mixed 2.0-1 [installed] [out-of-date]\n",
        "    mixed flags\n",
    );
    let parsed = parse_pacman_ss_output(sample);
    assert_eq!(parsed.len(), 5);

    assert_eq!(parsed[0].repo, "core");
    assert_eq!(parsed[0].name, "ripgrep");
    assert_eq!(parsed[0].version, "14.1-1");
    assert_eq!(parsed[0].description, "Fast grep continued line");
    assert!(parsed[0].installed);
    assert!(!parsed[0].is_aur);

    assert_eq!(parsed[1].repo, "AUR");
    assert!(parsed[1].is_aur);
    assert!(parsed[1].installed);

    assert_eq!(parsed[2].repo, "chaotic-aur");
    assert!(!parsed[2].is_aur);
    assert_eq!(parsed[2].version, "");
    assert_eq!(parsed[2].description, "no version");

    assert_eq!(parsed[3].name, "not-inst");
    assert!(!parsed[3].installed);
    assert_eq!(
        parsed[3].description,
        "[installed without close extra/indented-header 1.0-1"
    );

    assert_eq!(parsed[4].name, "mixed");
    assert!(parsed[4].installed);

    // Repo prefix length boundary (64 ok, 65 skipped) and invalid headers flush prior item.
    let repo_64 = "r".repeat(64);
    let repo_65 = "r".repeat(65);
    let headers = format!(
        "{repo_64}/ok-pkg 1.0-1\n    good\n\
         {repo_65}/skip-pkg 1.0-1\n    bad repo len\n\
         extra/.dot 1.0-1\n    bad dot\n\
         extra/Upper 1.0-1\n    bad case\n\
         extra/-dash 1.0-1\n    bad dash\n\
         no-slash 1.0-1\n    bad header\n\
         bad$/pkg 1.0-1\n    bad repo char\n"
    );
    let header_parsed = parse_pacman_ss_output(&headers);
    assert_eq!(header_parsed.len(), 1);
    assert_eq!(header_parsed[0].name, "ok-pkg");

    // Version & description Bidi/OSC/char-cap sanitization.
    let dirty_ver = format!("1.0\u{202E}2-1{}", "v".repeat(MAX_VERSION_CHARS + 20));
    let dirty_desc = format!(
        "Fast\t\x1b]8;;https://evil.example\x07\u{202E}App\x07\u{200B} {}",
        "汉".repeat(MAX_DESCRIPTION_CHARS + 20)
    );
    let dirty = format!("extra/clean-me {dirty_ver}\n    {dirty_desc}\n");
    let dirty_parsed = parse_pacman_ss_output(&dirty);
    assert_eq!(dirty_parsed.len(), 1);
    assert_eq!(dirty_parsed[0].version.chars().count(), MAX_VERSION_CHARS);
    assert!(dirty_parsed[0].version.starts_with("1.02-1vvv"));
    assert_eq!(dirty_parsed[0].description.chars().count(), MAX_DESCRIPTION_CHARS);
    assert!(dirty_parsed[0].description.starts_with("Fast App 汉"));
    assert!(!dirty_parsed[0].description.contains("evil.example"));

    // Unterminated CSI stops at `\n` instead of swallowing the following entry.
    let unterminated = "extra/a 1.0-1\x1b[31\nextra/firefox 1.0-1\n    Browser\n";
    assert!(strip_ansi_escapes(unterminated).contains("\nextra/firefox 1.0-1\n"));
    let unterminated_parsed = parse_pacman_ss_output(unterminated);
    assert_eq!(unterminated_parsed.len(), 2);
    assert_eq!(unterminated_parsed[1].name, "firefox");

    // Entry cap stops cleanly at MAX_SEARCH_RESULTS across header-to-header and blank-separated.
    let mut flood_packed = String::new();
    let mut flood_blank = String::new();
    for i in 0..(MAX_SEARCH_RESULTS + 40) {
        flood_packed.push_str(&format!("extra/pkg-{i} 1.0-1\n    desc {i}\n"));
        flood_blank.push_str(&format!("extra/pkg-{i} 1.0-1\n    desc {i}\n\n"));
    }
    assert_eq!(parse_pacman_ss_output(&flood_packed).len(), MAX_SEARCH_RESULTS);
    assert_eq!(parse_pacman_ss_output(&flood_blank).len(), MAX_SEARCH_RESULTS);
}
