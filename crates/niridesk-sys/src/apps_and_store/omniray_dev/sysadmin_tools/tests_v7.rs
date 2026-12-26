//! Unit tests for Omni-Ray Offline Toolkit v7 (`ref_tools.rs`):
//! bidirectional MIME <-> extension lookup, safe ASCII `0..=127` inspector (never emitting raw
//! control bytes), strict SemVer 2.0.0 precedence comparator, and bare-word anti-hijack.

use super::ref_tools::{eval_ascii, eval_mime, eval_semver};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

#[test]
fn mime_looks_up_extensions_compound_archives_and_case_folding() {
    let rs = try_eval_dev_tool("mime .RS").expect(".RS");
    assert_eq!(rs.primary_output, "text/rust");
    assert!(rs.subtitle.starts_with("Code · .rs"));
    assert!(rs.subtitle.contains("text/x-rust"));

    let kdl = try_eval_dev_tool("mime kdl").expect("kdl");
    assert_eq!(kdl.primary_output, "text/x-kdl");
    assert_eq!(kdl.subtitle, "Config · .kdl");

    let toml = try_eval_dev_tool("mime .toml").expect(".toml");
    assert_eq!(toml.primary_output, "application/toml");
    assert!(toml.subtitle.starts_with("Config · .toml"));

    let yaml = try_eval_dev_tool("mime yml").expect("yml");
    assert_eq!(yaml.primary_output, "application/yaml");
    assert!(yaml.subtitle.contains(".yaml, .yml"));
    assert!(yaml.subtitle.contains("text/yaml"));

    let json = eval_mime("JSON").expect("JSON");
    assert_eq!(json.primary_output, "application/json");

    let tgz = try_eval_dev_tool("mime .tar.gz").expect(".tar.gz");
    assert_eq!(tgz.primary_output, "application/x-compressed-tar");
    assert_eq!(tgz.subtitle, "Archive · .tar.gz, .tgz");
    assert_eq!(eval_mime("tar.gz").expect("tar.gz"), tgz);
    assert_eq!(eval_mime("tgz").expect("tgz"), tgz);

    let zst = eval_mime(".zst").expect(".zst");
    assert_eq!(zst.primary_output, "application/zstd");

    let tar_zst = eval_mime(".tar.zst").expect(".tar.zst");
    assert_eq!(tar_zst.primary_output, "application/x-zstd-compressed-tar");

    let desktop = eval_mime(".desktop").expect(".desktop");
    assert_eq!(desktop.primary_output, "application/x-desktop");
    assert!(desktop.subtitle.starts_with("Linux ·"));

    for (ext, expected) in [
        (".png", "image/png"),
        (".webp", "image/webp"),
        (".avif", "image/avif"),
        (".svg", "image/svg+xml"),
        (".mp4", "video/mp4"),
        (".mkv", "video/x-matroska"),
        (".flac", "audio/flac"),
        (".opus", "audio/opus"),
        (".pdf", "application/pdf"),
        (".wasm", "application/wasm"),
    ] {
        assert_eq!(eval_mime(ext).expect(ext).primary_output, expected, "ext {ext}");
    }
}

#[test]
fn mime_reverse_lookup_handles_canonical_and_alias_types() {
    let html = try_eval_dev_tool("mime text/html").expect("text/html");
    assert_eq!(html.primary_output, ".html .htm");
    assert_eq!(html.subtitle, "Web · text/html");

    let json = try_eval_dev_tool("mime APPLICATION/JSON").expect("application/json");
    assert_eq!(json.primary_output, ".json .map");
    assert_eq!(json.subtitle, "Data · application/json");

    let png = eval_mime("image/png").expect("image/png");
    assert_eq!(png.primary_output, ".png");
    assert_eq!(png.subtitle, "Image · image/png");

    let js_alias = eval_mime("application/javascript").expect("js alias");
    assert_eq!(js_alias.primary_output, ".js .mjs .cjs");
    assert_eq!(
        js_alias.subtitle,
        "Web · text/javascript (alias application/javascript)"
    );

    let yaml_alias = eval_mime("application/x-yaml").expect("yaml alias");
    assert_eq!(yaml_alias.primary_output, ".yaml .yml");
    assert!(yaml_alias.subtitle.contains("alias application/x-yaml"));
}

#[test]
fn mime_rejects_malformed_and_unknown_queries() {
    for bad in [
        "",
        ".",
        "..",
        "..rs",
        "no_such_ext",
        "image/no-such-type",
        "image/png extra",
        ".png extra",
        "a/b/c",
    ] {
        assert!(eval_mime(bad).is_none(), "expected None for mime {bad:?}");
    }
}

#[test]
fn ascii_inspects_all_formats_and_never_emits_raw_control_bytes() {
    let nul = try_eval_dev_tool("ascii nul").expect("nul");
    assert_eq!(nul.primary_output, "NUL · 0 · 0x00");
    assert_eq!(
        nul.subtitle,
        "Control (Null) · \\0 · DEC 0 · HEX 0x00 · OCT 0o000 · BIN 00000000"
    );
    assert_eq!(eval_ascii("0").expect("0"), nul);
    assert_eq!(eval_ascii("0x00").expect("0x00"), nul);
    assert_eq!(eval_ascii("0o0").expect("0o0"), nul);

    let tab = eval_ascii("tab").expect("tab");
    assert_eq!(tab.primary_output, "HT · 9 · 0x09");
    assert!(tab.subtitle.contains("\\t"));
    assert_eq!(eval_ascii("9").expect("9"), tab);

    let lf = try_eval_dev_tool("ascii lf").expect("lf");
    assert_eq!(lf.primary_output, "LF · 10 · 0x0A");
    assert!(lf.subtitle.contains("\\n"));
    assert!(lf.subtitle.contains("OCT 0o012 · BIN 00001010"));
    assert_eq!(eval_ascii("0x0a").expect("0x0a"), lf);
    assert_eq!(eval_ascii("0o12").expect("0o12"), lf);

    let cr = eval_ascii("CR").expect("CR");
    assert_eq!(cr.primary_output, "CR · 13 · 0x0D");
    assert!(cr.subtitle.contains("\\r"));

    let esc = try_eval_dev_tool("ascii esc").expect("esc");
    assert_eq!(esc.primary_output, "ESC · 27 · 0x1B");
    assert!(esc.subtitle.contains("\\e"));
    assert_eq!(eval_ascii("0X1B").expect("0X1B"), esc);
    assert_eq!(eval_ascii("\x1b").expect("raw ESC"), esc);

    let space = try_eval_dev_tool("ascii space").expect("space");
    assert_eq!(space.primary_output, "SPACE · 32 · 0x20");
    assert_eq!(
        space.subtitle,
        "Whitespace (Space) · DEC 32 · HEX 0x20 · OCT 0o040 · BIN 00100000"
    );
    assert_eq!(eval_ascii("sp").expect("sp"), space);
    assert_eq!(eval_ascii("' '").expect("quoted space"), space);
    assert_eq!(eval_ascii("0o40").expect("0o40"), space);

    let cap_a = try_eval_dev_tool("ascii A").expect("A");
    assert_eq!(cap_a.primary_output, "'A' · 65 · 0x41");
    assert_eq!(
        cap_a.subtitle,
        "Uppercase · DEC 65 · HEX 0x41 · OCT 0o101 · BIN 01000001"
    );
    assert_eq!(eval_ascii("65").expect("65"), cap_a);
    assert_eq!(eval_ascii("0x41").expect("0x41"), cap_a);
    assert_eq!(eval_ascii("0o101").expect("0o101"), cap_a);

    let digit_0 = eval_ascii("'0'").expect("quoted 0");
    assert_eq!(digit_0.primary_output, "'0' · 48 · 0x30");
    assert!(digit_0.subtitle.starts_with("Digit · DEC 48"));

    let del = try_eval_dev_tool("ascii del").expect("del");
    assert_eq!(del.primary_output, "DEL · 127 · 0x7F");
    assert_eq!(
        del.subtitle,
        "Control (Delete) · DEC 127 · HEX 0x7F · OCT 0o177 · BIN 01111111"
    );
    assert_eq!(eval_ascii("127").expect("127"), del);
    assert_eq!(eval_ascii("0x7f").expect("0x7f"), del);
    assert_eq!(eval_ascii("0o177").expect("0o177"), del);

    // Exhaustive safety invariant across all 128 ASCII values: zero raw control bytes emitted.
    for code in 0u8..=127 {
        let res = eval_ascii(&code.to_string()).expect("valid ASCII code");
        assert!(
            !res.primary_output.bytes().any(|b| b < 0x20 || b == 0x7F),
            "raw control byte leaked in primary_output for {code}: {:?}",
            res.primary_output
        );
        assert!(
            !res.subtitle.bytes().any(|b| b < 0x20 || b == 0x7F),
            "raw control byte leaked in subtitle for {code}: {:?}",
            res.subtitle
        );
    }
}

#[test]
fn ascii_rejects_out_of_range_and_malformed_inputs() {
    for bad in [
        "",
        "128",
        "255",
        "010",
        "00",
        "-1",
        "0x",
        "0x80",
        "0x100",
        "0x0041",
        "0o",
        "0o200",
        "0o8",
        "0o0001",
        "é",
        "hello",
        "65 extra",
        "''",
        "'é'",
    ] {
        assert!(eval_ascii(bad).is_none(), "expected None for ascii {bad:?}");
    }
}

#[test]
fn semver_follows_spec_precedence_and_ignores_build_metadata() {
    let cases = [
        ("1.2.3", "1.2.4", "<", "patch"),
        ("v1.2.3", "V1.2.3", "=", "equal"),
        ("1.9.0", "1.10.0", "<", "minor"),
        ("2.0.0", "1.99.99", ">", "major"),
        // SemVer 2.0.0 §11.4.4 reference chain
        ("1.0.0-alpha", "1.0.0-alpha.1", "<", "prerelease"),
        ("1.0.0-alpha.1", "1.0.0-alpha.beta", "<", "prerelease"),
        ("1.0.0-alpha.beta", "1.0.0-beta", "<", "prerelease"),
        ("1.0.0-beta", "1.0.0-beta.2", "<", "prerelease"),
        ("1.0.0-beta.2", "1.0.0-beta.11", "<", "prerelease"),
        ("1.0.0-beta.11", "1.0.0-rc.1", "<", "prerelease"),
        ("1.0.0-rc.1", "1.0.0", "<", "prerelease"),
        // Numeric < non-numeric, ASCII order, hyphens in prerelease
        ("1.0.0-999", "1.0.0-0a", "<", "prerelease"),
        ("1.0.0-A", "1.0.0-a", "<", "prerelease"),
        ("1.0.0--", "1.0.0-0", ">", "prerelease"),
        ("1.0.0-alpha.1", "1.0.0-alpha-1", "<", "prerelease"),
        // Build metadata ignored & hyphens permitted in build metadata
        ("1.0.0+build.1", "1.0.0+build.2", "=", "equal, build ignored"),
        ("1.0.0+exp.sha-5114f85", "1.0.0", "=", "equal, build ignored"),
        ("1.0.0-alpha+001", "1.0.0-alpha+20130313144700", "=", "equal, build ignored"),
        // Arbitrary-precision integer comparison (no overflow)
        ("99999999999999999999999999.0.0", "99999999999999999999999998.0.0", ">", "major"),
        ("1.0.0-9999999999999999999999999", "1.0.0-10000000000000000000000000", "<", "prerelease"),
        // Distinct from Arch `vercmp`: `-1` is a prerelease in SemVer, not pkgrel.
        ("1.0.0-1", "1.0.0", "<", "prerelease"),
    ];

    for (v1, v2, sym, decided) in cases {
        let res = try_eval_dev_tool(&format!("semver {v1} {v2}"))
            .unwrap_or_else(|| panic!("expected Some for semver {v1} {v2}"));
        assert_eq!(res.primary_output, format!("{v1} {sym} {v2}"));
        assert!(
            res.subtitle.contains(decided),
            "expected {decided:?} in subtitle {:?} for {v1} vs {v2}",
            res.subtitle
        );
    }

    let build_note = eval_semver("1.0.0-alpha+999 1.0.0-beta+001").expect("build note");
    assert_eq!(build_note.primary_output, "1.0.0-alpha+999 < 1.0.0-beta+001");
    assert!(build_note.subtitle.contains("+build ignored"));
}

#[test]
fn semver_rejects_malformed_versions_and_wrong_arity() {
    for bad in [
        "",
        "1.2.3",
        "1.2.3 1.2.4 1.2.5",
        "1.2 1.2.0",
        "1 1.0.0",
        "1.2.3.4 1.2.3",
        "01.2.3 1.2.3",
        "1.02.3 1.2.3",
        "1.2.03 1.2.3",
        "vv1.2.3 1.2.3",
        "1.2.3- 1.2.3",
        "1.2.3+ 1.2.3",
        "1.2.3-alpha..1 1.2.3",
        "1.2.3+build..1 1.2.3",
        "1.2.3-01 1.2.3",
        "1.2.3-00 1.2.3",
        "1.2.3-alpha_1 1.2.3",
        "1.2.3+build_1 1.2.3",
        "1.2.3-alpha+a+b 1.2.3",
        "1.2.3-alpha! 1.2.3",
        ".1.2.3 1.2.3",
        "1.2.3. 1.2.3",
        "v.1.2.3 1.2.3",
    ] {
        assert!(eval_semver(bad).is_none(), "expected None for semver {bad:?}");
    }
}

#[test]
fn v7_commands_never_hijack_bare_words_or_whitespace_only_args() {
    for bare in [
        "mime",
        "ascii",
        "semver",
        "mime   ",
        "ascii   ",
        "semver   ",
        "MIME",
        "ASCII",
        "SEMVER",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare or empty-arg query {bare:?} must return None"
        );
    }
}
