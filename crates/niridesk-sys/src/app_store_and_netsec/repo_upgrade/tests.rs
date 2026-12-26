//! Focused Unit Tests for `app_store_and_netsec::repo_upgrade` Hardening.
//!
//! - **What this file owns**: Unit tests covering newly added Bidi/format validation, dot-prefix
//!   and batch-cap guards, `--` end-of-options invariants, ANSI CSI/OSC + whitespace-first Bidi
//!   sanitization, entry/field caps, and UTF-8-safe Polkit output tail clamping.
//! - **Explicitly does NOT touch**: Host `/var/lib/pacman`, network repositories, or `pkexec`.
//!   Core parser/guard regression tests remain intact in the sibling `app_store_and_netsec/tests.rs`.

use std::collections::HashSet;

use super::guard::{
    MAX_PACKAGES_PER_OP, MAX_SEARCH_TERMS, PROTECTED_CORE_PACKAGES,
    build_polkit_install_packages_args, build_polkit_uninstall_packages_args, build_search_args,
    is_protected_core_package, validate_arch_package_name, validate_arch_search_query,
};
use super::sanitize::{
    MAX_DESCRIPTION_CHARS, MAX_OUTPUT_TAIL_BYTES, MAX_OUTPUT_TAIL_LINES, MAX_VERSION_CHARS,
    format_output_tail,
};
use super::search::{MAX_SEARCH_RESULTS, parse_pacman_ss_output};

#[test]
fn validation_rejects_bidi_format_dot_prefix_overlong_lists_and_keeps_end_of_options() {
    // Unicode Bidi overrides and invisible zero-width format characters bypass `char::is_control`.
    for bad_q in [
        "fire\u{202E}fox",
        "\u{200B}-Syu",
        "pkg\u{2066}name",
        "\u{FEFF}ripgrep",
        "a\u{061C}b",
    ] {
        assert!(
            validate_arch_search_query(bad_q).is_err(),
            "expected Bidi/format rejection for query {bad_q:?}"
        );
    }

    // Term count ceiling enforced cleanly.
    let too_many_terms = vec!["pkg"; MAX_SEARCH_TERMS + 1].join(" ");
    assert!(validate_arch_search_query(&too_many_terms).is_err());

    let valid_terms = validate_arch_search_query("wayland bar").unwrap();
    let search_args = build_search_args(&valid_terms);
    assert_eq!(
        search_args,
        vec!["-Ss", "--color", "never", "--", "wayland", "bar"]
    );

    // Leading dot violates ALPM/makepkg naming rules and risks dotfile/path confusion.
    for bad_pkg in [".hidden", "..", ".foo-bar"] {
        assert!(
            validate_arch_package_name(bad_pkg).is_err(),
            "expected dot-prefix rejection for {bad_pkg:?}"
        );
    }

    // Batch cap enforced on privileged install/uninstall builders.
    let over_batch: Vec<String> = (0..=MAX_PACKAGES_PER_OP).map(|i| format!("pkg-{i}")).collect();
    assert!(build_polkit_install_packages_args(&over_batch).is_err());
    assert!(build_polkit_uninstall_packages_args(&over_batch).is_err());

    let install_args = build_polkit_install_packages_args(&["ripgrep".into()]).unwrap();
    assert_eq!(
        install_args,
        vec!["pacman", "-Syu", "--needed", "--noconfirm", "--", "ripgrep"]
    );
    let remove_args = build_polkit_uninstall_packages_args(&["ripgrep".into()]).unwrap();
    assert_eq!(
        remove_args,
        vec!["pacman", "-Rn", "--noconfirm", "--", "ripgrep"]
    );
}

#[test]
fn parser_and_output_tail_sanitize_bidi_whitespace_first_and_enforce_caps() {
    let dirty_ver = format!("1.0\u{202E}2-1{}", "x".repeat(MAX_VERSION_CHARS + 20));
    let dirty_desc_long = format!(
        "Fast\t\x1b]8;;https://evil.example\x07\u{202E}Browser\x07\u{200B}  v2\n    {}",
        "d".repeat(MAX_DESCRIPTION_CHARS + 50)
    );
    let sample = format!(
        "\x1b[1;35mextra/\x1b[0m\x1b[1mdemo-app\x1b[0m {dirty_ver} [installed]\n    {dirty_desc_long}\n"
    );
    let parsed = parse_pacman_ss_output(&sample);
    assert_eq!(parsed.len(), 1);

    let item = &parsed[0];
    assert_eq!(item.name, "demo-app");
    assert!(item.installed);
    assert_eq!(item.version.chars().count(), MAX_VERSION_CHARS);
    assert!(item.version.starts_with("1.02-1xxx"));
    assert!(
        !item.version.contains('\u{202E}') && !item.version.contains('\t'),
        "version must be Bidi/control-free: {:?}",
        item.version
    );
    assert!(item.description.starts_with("Fast Browser v2 d"));
    assert_eq!(item.description.chars().count(), MAX_DESCRIPTION_CHARS);
    assert!(
        !item.description.contains('\u{202E}')
            && !item.description.contains('\u{200B}')
            && !item.description.contains('\x07')
            && !item.description.contains('\x1b')
            && !item.description.contains("evil.example"),
        "description leaked escape/Bidi/OSC payload: {:?}",
        item.description
    );

    // Entry cap stops parsing cleanly at MAX_SEARCH_RESULTS.
    let mut flood = String::new();
    for i in 0..(MAX_SEARCH_RESULTS + 40) {
        flood.push_str(&format!("extra/pkg-{i} 1.0-1\n    desc {i}\n"));
    }
    let flooded = parse_pacman_ss_output(&flood);
    assert_eq!(flooded.len(), MAX_SEARCH_RESULTS);

    // Output tail keeps newlines, strips Bidi/CSI/OSC, enforces line & UTF-8 byte caps.
    let mut raw_out = String::new();
    for i in 0..(MAX_OUTPUT_TAIL_LINES + 10) {
        raw_out.push_str(&format!("line\t{i}\u{202E}\x07\n"));
    }
    let raw_err = format!("err \x1b[31m{}\x1b[0m", "汉".repeat(2000));
    let tail = format_output_tail(raw_out.as_bytes(), raw_err.as_bytes());
    assert!(tail.len() <= MAX_OUTPUT_TAIL_BYTES);
    assert!(tail.lines().count() <= MAX_OUTPUT_TAIL_LINES);
    assert!(!tail.contains('\u{202E}') && !tail.contains('\x07') && !tail.contains('\x1b'));
    assert!(tail.contains("汉"));
}

#[test]
fn protected_core_package_guard_has_38_unique_entries_and_csi_stops_at_newline() {
    assert_eq!(PROTECTED_CORE_PACKAGES.len(), 38);
    let mut seen = HashSet::new();
    for &pkg in PROTECTED_CORE_PACKAGES {
        assert!(seen.insert(pkg), "duplicate protected package: {pkg}");
        assert!(
            validate_arch_package_name(pkg).is_ok(),
            "protected package name invalid: {pkg}"
        );
        assert!(is_protected_core_package(pkg));
        assert!(
            build_polkit_uninstall_packages_args(&[pkg.to_string()]).is_err(),
            "expected removal block for {pkg}"
        );
    }

    // Unterminated CSI sequence must halt at `\n` instead of swallowing the next line.
    let unterminated = "extra/a 1.0-1\x1b[31\nextra/firefox 1.0-1\n    Browser\n";
    let stripped_direct = crate::app_store_and_netsec::strip_ansi_escapes(unterminated);
    assert!(stripped_direct.contains("\nextra/firefox 1.0-1\n"));
    let parsed = parse_pacman_ss_output(unterminated);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[1].name, "firefox");
}
