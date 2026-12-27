//! Unit tests for `types_and_guards` submodules (`models`, `kdl_syntax`, `env_and_kernel`,
//! and `niri_guards`).
//!
//! - **What this file owns**: Isolated RAII temp-dir and pure unit tests for THP parsing/reading,
//!   `HealthAuditItem` / `SystemHealthAuditReport` serialization & bilingual accessors, KDL
//!   structural & `custom-window-rules.kdl` marker/metadata validation, and `environment.d`
//!   drop-in symlink/size/content checks.
//! - **Explicitly does NOT touch**: Live `/sys`, `/etc`, or user `$XDG_CONFIG_HOME` paths.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::MAX_AUDIT_CONFIG_BYTES;
use super::env_and_kernel::{
    MAX_THP_READ_BYTES, inspect_session_env_dropins, parse_transparent_hugepage_mode,
    read_transparent_hugepage_mode_from,
};
use super::kdl_syntax::{validate_custom_window_rules_kdl_text, validate_kdl_structural_syntax};
use super::models::{AuditSeverity, HealthAuditItem, SystemHealthAuditReport};
use crate::arch_mirrors_bundle::USER_ENV_DROPIN_REL_PATH;
use crate::net_advanced::PROXY_DROPIN_REL_PATH;
use crate::window_rules::{CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER};

type KdlValidationResult = Result<(), String>;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_WS: [char; 11] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2003}', '\u{2009}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}', '\u{0085}',
];

const _: () = {
    assert!(MAX_AUDIT_CONFIG_BYTES == 512 * 1024);
    assert!(MAX_THP_READ_BYTES == 4 * 1024);
    assert!(ALL_17_BIDI.len() == 17);
    assert!(UNICODE_WS.len() == 11);
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped to a single test, removed deterministically on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nd-audit-guard-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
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

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00_u8..=0x1F_u8 {
        out.push(b as char);
    }
    out.push('\x7F');
    for b in 0x80_u8..=0x9F_u8 {
        out.push(b as char);
    }
    assert_eq!(out.len(), 65);
    out
}

#[test]
fn read_transparent_hugepage_mode_bounds_symlinks_and_errors() {
    let dir = TempDir::new("thp-guard");

    let real = dir.path().join("enabled");
    fs::write(&real, "always [madvise] never\n").expect("write enabled");
    assert_eq!(read_transparent_hugepage_mode_from(&real), "madvise");

    // Sysfs paths may traverse symlinks; `O_NOFOLLOW` must NOT be used here.
    let link = dir.path().join("enabled-link");
    symlink(&real, &link).expect("create symlink");
    assert_eq!(read_transparent_hugepage_mode_from(&link), "madvise");

    // Dangling symlink degrades cleanly to unavailable.
    let dangling = dir.path().join("dangling");
    symlink(dir.path().join("nonexistent-target"), &dangling).expect("create dangling symlink");
    assert_eq!(read_transparent_hugepage_mode_from(&dangling), "unavailable");

    // Exact boundary (MAX_THP_READ_BYTES) succeeds; MAX_THP_READ_BYTES + 1 is rejected.
    let exact = dir.path().join("exact");
    let prefix = "always [never] madvise ";
    let mut exact_payload = String::from(prefix);
    exact_payload.push_str(&"x".repeat(MAX_THP_READ_BYTES - prefix.len()));
    assert_eq!(exact_payload.len(), MAX_THP_READ_BYTES);
    fs::write(&exact, exact_payload).expect("write exact");
    assert_eq!(read_transparent_hugepage_mode_from(&exact), "never");

    let huge = dir.path().join("huge");
    let mut huge_payload = String::from(prefix);
    huge_payload.push_str(&"x".repeat(MAX_THP_READ_BYTES));
    fs::write(&huge, huge_payload).expect("write huge");
    assert_eq!(read_transparent_hugepage_mode_from(&huge), "unavailable");

    // Invalid UTF-8, directory, and missing paths degrade to unavailable.
    let bad_utf8 = dir.path().join("bad-utf8");
    fs::write(&bad_utf8, [0xFF_u8, 0xFE_u8, b'[', b']']).expect("write bad utf8");
    assert_eq!(read_transparent_hugepage_mode_from(&bad_utf8), "unavailable");
    assert_eq!(read_transparent_hugepage_mode_from(dir.path()), "unavailable");
    assert_eq!(
        read_transparent_hugepage_mode_from(&dir.path().join("missing")),
        "unavailable"
    );
}

#[test]
fn parse_transparent_hugepage_mode_handles_all_tokens_and_adversarial_whitespace() {
    assert_eq!(parse_transparent_hugepage_mode("[always] madvise never"), "always");
    assert_eq!(parse_transparent_hugepage_mode("always [madvise] never"), "madvise");
    assert_eq!(parse_transparent_hugepage_mode("always madvise [never]"), "never");
    assert_eq!(parse_transparent_hugepage_mode("always [defer] never"), "unknown");
    assert_eq!(parse_transparent_hugepage_mode("[]"), "unknown");
    assert_eq!(parse_transparent_hugepage_mode("always madvise never"), "unavailable");
    assert_eq!(parse_transparent_hugepage_mode(""), "unavailable");
    // First bracketed token wins.
    assert_eq!(parse_transparent_hugepage_mode("[never] [always]"), "never");

    for ws in UNICODE_WS {
        let input = format!("always{ws}[madvise]{ws}never");
        assert_eq!(parse_transparent_hugepage_mode(&input), "madvise");
    }

    // Bidi/invisible or non-whitespace C0/DEL/C1 adjacent to brackets prevents false match.
    for ch in ALL_17_BIDI {
        let tainted = format!("always [{ch}madvise] never");
        assert_eq!(parse_transparent_hugepage_mode(&tainted), "unknown");
    }
    for ch in c0_del_c1_chars() {
        if !ch.is_whitespace() {
            let tainted = format!("always [{ch}always] never");
            assert_eq!(parse_transparent_hugepage_mode(&tainted), "unknown");
        }
    }
}

#[test]
fn models_bilingual_accessors_and_serde_roundtrip() {
    let item = HealthAuditItem {
        layer_index: 1,
        layer_zh: "合成器".into(),
        layer_en: "Compositor".into(),
        title_zh: "配置校验".into(),
        title_en: "Config check".into(),
        severity: AuditSeverity::Ok,
        detail_zh: "正常".into(),
        detail_en: "Healthy".into(),
        hint_zh: "无需操作".into(),
        hint_en: "No action needed".into(),
    };
    assert_eq!(item.layer_label(true), "合成器");
    assert_eq!(item.layer_label(false), "Compositor");
    assert_eq!(item.title(true), "配置校验");
    assert_eq!(item.title(false), "Config check");
    assert_eq!(item.detail(true), "正常");
    assert_eq!(item.detail(false), "Healthy");
    assert_eq!(item.hint(true), "无需操作");
    assert_eq!(item.hint(false), "No action needed");

    let report = SystemHealthAuditReport {
        generated_at_ms: 1_700_000_000_000,
        ok_count: 1,
        warn_count: 0,
        error_count: 0,
        items: vec![item],
    };
    let json = serde_json::to_string(&report).expect("serialize report");
    assert!(json.contains("\"severity\":\"ok\""));
    let roundtrip: SystemHealthAuditReport =
        serde_json::from_str(&json).expect("deserialize report");
    assert_eq!(roundtrip, report);

    for (sev, expected) in [
        (AuditSeverity::Ok, "\"ok\""),
        (AuditSeverity::Warn, "\"warn\""),
        (AuditSeverity::Error, "\"error\""),
    ] {
        assert_eq!(serde_json::to_string(&sev).expect("serialize severity"), expected);
    }
}

#[test]
fn validate_kdl_structural_syntax_covers_comments_strings_raw_strings_and_braces() {
    let ok_cases: &[&str] = &[
        "",
        "node { child \"hello { \\\"world\\\" }\" }\n",
        "// line comment with { unmatched braces\nnode {}\n",
        "/* outer /* nested { */ still comment } */ node {}\n",
        "node r\"raw { \\n }\" // backslash is literal in raw strings\n",
        "node r##\"contains \"# and }\"##\n",
        &format!("node r{}\"max64\"{}\n", "#".repeat(64), "#".repeat(64)),
        // Identifier ending in `r` must not trigger raw-string scanning.
        "bar\"quoted\" {}\n",
        "foo_r\"quoted\" {}\n",
        // Lone `r#` without opening quote is treated as plain text.
        "r# plain {}\n",
    ];
    for case in ok_cases {
        let res: KdlValidationResult = validate_kdl_structural_syntax(case);
        assert!(res.is_ok(), "expected ok for {case:?}, got {res:?}");
    }

    let err_cases: &[&str] = &[
        "node {\0}",
        "node { child ",
        "node }",
        "node { { }",
        "/* unclosed",
        "/* outer /* nested */ unclosed",
        "node \"unclosed",
        "node \"escaped quote\\\"",
        "node r\"unclosed",
        "node r##\"wrong hash count\"#",
        &format!("node r{}\"x\"{}\n", "#".repeat(65), "#".repeat(65)),
        &format!("node r{}\"x\"{}\n", "#".repeat(128), "#".repeat(128)),
    ];
    for case in err_cases {
        let res: KdlValidationResult = validate_kdl_structural_syntax(case);
        assert!(res.is_err(), "expected err for {case:?}");
    }
}

#[test]
fn validate_custom_window_rules_kdl_checks_markers_metadata_and_syntax() {
    let valid = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{\"id\":\"ff\",\"name\":\"Firefox\",\"app_id_regex\":\"^firefox$\"}}\n\
         window-rule {{\n    match app-id=\"^firefox$\"\n}}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&valid).is_ok());

    // No markers at all is valid as long as structural KDL is valid.
    assert!(validate_custom_window_rules_kdl_text("window-rule {}\n").is_ok());

    // Invalid structural KDL fails before marker checks.
    assert!(validate_custom_window_rules_kdl_text("window-rule {\n").is_err());

    let dup_begin = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n{CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&dup_begin).is_err());

    let dup_end = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n{CUSTOM_WINDOW_RULES_END_MARKER}\n{CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&dup_end).is_err());

    let end_before_begin = format!(
        "{CUSTOM_WINDOW_RULES_END_MARKER}\n{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&end_before_begin).is_err());

    let unclosed_begin = format!("{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n");
    assert!(validate_custom_window_rules_kdl_text(&unclosed_begin).is_err());

    let bad_json = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{not json}}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&bad_json).is_err());

    let bad_meta = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{\"id\":\"bad id!\"}}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&bad_meta).is_err());

    let nul_meta = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{\"id\":\"ok\",\"name\":\"a\0b\"}}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&nul_meta).is_err());
}

#[test]
fn inspect_session_env_dropins_validates_files_boundaries_and_rejects_symlinks_or_dirs() {
    let dir = TempDir::new("session-env");
    let empty = inspect_session_env_dropins(dir.path());
    assert!(empty.present_ok.is_empty());
    assert!(empty.invalid.is_empty());

    let env_dir = dir.path().join("environment.d");
    fs::create_dir_all(&env_dir).expect("create environment.d");
    fs::write(
        dir.path().join(PROXY_DROPIN_REL_PATH),
        "HTTP_PROXY=http://127.0.0.1:7890\n",
    )
    .expect("write proxy dropin");
    fs::write(dir.path().join(USER_ENV_DROPIN_REL_PATH), "EDITOR=nvim\n")
        .expect("write user-env dropin");

    let ok = inspect_session_env_dropins(dir.path());
    assert_eq!(ok.present_ok, vec!["60-niridesk-proxy.conf", "61-niridesk-user-env.conf"]);
    assert!(ok.invalid.is_empty());

    // Invalid content (NUL / malformed) is rejected.
    fs::write(dir.path().join(USER_ENV_DROPIN_REL_PATH), "EDITOR=nv\0im\n")
        .expect("write bad user-env");
    let bad_content = inspect_session_env_dropins(dir.path());
    assert_eq!(bad_content.present_ok, vec!["60-niridesk-proxy.conf"]);
    assert_eq!(bad_content.invalid, vec!["61-niridesk-user-env.conf"]);

    // Directory in place of drop-in file -> rejected.
    fs::remove_file(dir.path().join(USER_ENV_DROPIN_REL_PATH)).expect("remove file");
    fs::create_dir(dir.path().join(USER_ENV_DROPIN_REL_PATH)).expect("create dir at dropin path");
    let dir_dropin = inspect_session_env_dropins(dir.path());
    assert_eq!(dir_dropin.present_ok, vec!["60-niridesk-proxy.conf"]);
    assert_eq!(dir_dropin.invalid, vec!["61-niridesk-user-env.conf"]);
    fs::remove_dir(dir.path().join(USER_ENV_DROPIN_REL_PATH)).expect("remove dir at dropin path");

    // Oversized file (MAX_AUDIT_CONFIG_BYTES + 1) -> rejected.
    fs::write(
        dir.path().join(USER_ENV_DROPIN_REL_PATH),
        format!("EDITOR={}\n", "a".repeat(MAX_AUDIT_CONFIG_BYTES as usize + 1)),
    )
    .expect("write oversized user-env");
    // Symlink in place of proxy drop-in -> rejected.
    let target = dir.path().join("proxy-target.conf");
    fs::write(&target, "HTTP_PROXY=http://127.0.0.1:7890\n").expect("write proxy target");
    fs::remove_file(dir.path().join(PROXY_DROPIN_REL_PATH)).expect("remove proxy dropin");
    symlink(&target, dir.path().join(PROXY_DROPIN_REL_PATH)).expect("symlink proxy dropin");

    let bad = inspect_session_env_dropins(dir.path());
    assert!(bad.present_ok.is_empty());
    assert_eq!(bad.invalid, vec!["60-niridesk-proxy.conf", "61-niridesk-user-env.conf"]);

    // Symlinked `environment.d` directory -> valid regular target still rejected.
    let sym_root = TempDir::new("session-env-symdir");
    symlink(&env_dir, sym_root.path().join("environment.d")).expect("symlink environment.d");
    fs::write(dir.path().join(USER_ENV_DROPIN_REL_PATH), "EDITOR=nvim\n")
        .expect("restore valid user-env");
    let sym_dir_res = inspect_session_env_dropins(sym_root.path());
    assert!(sym_dir_res.present_ok.is_empty());
    assert_eq!(
        sym_dir_res.invalid,
        vec!["60-niridesk-proxy.conf", "61-niridesk-user-env.conf"]
    );
}
