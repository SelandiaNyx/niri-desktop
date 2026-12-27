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
use super::niri_guards::inspect_niri_guard_kdls;
use crate::arch_mirrors_bundle::USER_ENV_DROPIN_REL_PATH;
use crate::net_advanced::PROXY_DROPIN_REL_PATH;
use crate::window_rules::{CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER};

type KdlValidationResult = Result<(), String>;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Canonical 18 non-control, non-ASCII Unicode whitespace characters.
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(MAX_AUDIT_CONFIG_BYTES == 512 * 1024);
    assert!(MAX_THP_READ_BYTES == 4 * 1024);
    assert!(ALL_17_BIDI.len() == 17);
    assert!(UNICODE_WS_18.len() == 18);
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
    assert_eq!(parse_transparent_hugepage_mode("[madvise"), "unavailable");
    assert_eq!(parse_transparent_hugepage_mode("madvise]"), "unavailable");
    assert_eq!(parse_transparent_hugepage_mode("[ always ]"), "unavailable");
    assert_eq!(parse_transparent_hugepage_mode("[[always]]"), "unknown");

    let controls = c0_del_c1_chars();
    assert!(
        UNICODE_WS_18.iter().all(|c| !c.is_control() && !c.is_ascii() && c.is_whitespace()),
        "UNICODE_WS_18 must contain only non-control non-ASCII Unicode whitespace"
    );
    assert!(UNICODE_WS_18.iter().all(|c| !controls.contains(c)));

    for ws in UNICODE_WS_18 {
        let input = format!("always{ws}[madvise]{ws}never");
        assert_eq!(parse_transparent_hugepage_mode(&input), "madvise");
    }

    // Bidi/invisible or non-whitespace C0/DEL/C1 adjacent to brackets prevents false match.
    for ch in ALL_17_BIDI {
        let tainted_inner = format!("always [{ch}madvise] never");
        assert_eq!(parse_transparent_hugepage_mode(&tainted_inner), "unknown");
        let tainted_outer = format!("always {ch}[always] never");
        assert_eq!(parse_transparent_hugepage_mode(&tainted_outer), "unavailable");
    }
    for ch in controls {
        if ch.is_whitespace() {
            let separated = format!("always{ch}[never]{ch}madvise");
            assert_eq!(parse_transparent_hugepage_mode(&separated), "never");
        } else {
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
        let s = serde_json::to_string(&sev).expect("serialize severity");
        assert_eq!(s, expected);
        assert_eq!(serde_json::from_str::<AuditSeverity>(&s).expect("deserialize"), sev);
    }
    assert!(serde_json::from_str::<AuditSeverity>("\"critical\"").is_err());

    // Empty report roundtrip.
    let empty = SystemHealthAuditReport {
        generated_at_ms: 0,
        ok_count: 0,
        warn_count: 0,
        error_count: 0,
        items: Vec::new(),
    };
    let ej = serde_json::to_string(&empty).expect("serialize empty report");
    assert_eq!(serde_json::from_str::<SystemHealthAuditReport>(&ej).expect("deserialize"), empty);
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
        // Line comment containing `/*` does not open a block comment.
        "// /* not a block comment\nnode {}\n",
        // Block comment containing `//` does not suppress closing `*/`.
        "/* // still block comment */ node {}\n",
        // Raw string containing comment markers, braces, and backslash.
        "node r#\"/* { \\ \"#\" } */\"#\n",
    ];
    for case in ok_cases {
        let res: KdlValidationResult = validate_kdl_structural_syntax(case);
        assert!(res.is_ok(), "expected ok for {case:?}, got {res:?}");
    }

    // Hyphenated identifier ending in `r` must not trigger raw-string scanning.
    let hyphen_raw = "foo-r\"escaped \\\" quote\" {}\n";
    assert!(validate_kdl_structural_syntax(hyphen_raw).is_ok());
    let hyphen_unclosed = validate_kdl_structural_syntax("foo-r\"unclosed");
    assert_eq!(hyphen_unclosed, Err("unclosed KDL string literal".into()));
    // NOTE (prod observation): `kdl_syntax.rs` rejects NUL (`\0`) only; other C0/DEL/C1 controls
    // (e.g. ESC `\x1B`, DEL `\x7F`) and Bidi formatting chars are accepted by the structural pass.
    for ch in c0_del_c1_chars() {
        let sample = format!("node \"{ch}\"\n");
        let res = validate_kdl_structural_syntax(&sample);
        if ch == '\0' {
            assert!(res.is_err(), "NUL must be rejected");
        } else {
            assert!(res.is_ok(), "expected current prod pass for control U+{:04X}", ch as u32);
        }
    }
    for ch in ALL_17_BIDI {
        assert!(validate_kdl_structural_syntax(&format!("node \"{ch}\"\n")).is_ok());
    }
    for ch in UNICODE_WS_18 {
        assert!(validate_kdl_structural_syntax(&format!("node{ch}{{}}\n")).is_ok());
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

    // Whitespace around markers is trimmed cleanly; empty file is valid.
    assert!(validate_custom_window_rules_kdl_text("").is_ok());
    let indented = format!(
        "   {CUSTOM_WINDOW_RULES_BEGIN_MARKER}   \n   {CUSTOM_WINDOW_RULES_END_MARKER}   \n"
    );
    assert!(validate_custom_window_rules_kdl_text(&indented).is_ok());

    // Commented-out invalid metadata and markers inside `/* ... */` (including nested comments)
    // and inside multiline quoted/raw strings are ignored cleanly.
    let meta_in_block_comment = "/*\n// @niridesk-window-rule {not json}\n*/\n";
    assert!(validate_custom_window_rules_kdl_text(meta_in_block_comment).is_ok());
    let meta_in_nested_comment = format!(
        "/* outer\n/* inner */\n{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{not json}}\n*/\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&meta_in_nested_comment).is_ok());
    let meta_in_quoted_string = format!(
        "node \"line1\n{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{not json}}\n\"\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&meta_in_quoted_string).is_ok());
    let meta_in_raw_string = format!(
        "node r#\"line1\n{CUSTOM_WINDOW_RULES_END_MARKER}\n\
         // @niridesk-window-rule {{not json}}\n\"#\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&meta_in_raw_string).is_ok());

    // Closing a block comment, raw string containing `/*`, line comment containing `/*`, or
    // backslash-escaped newline in a multiline string restores top-level metadata validation.
    let after_raw_open_comment = "node r#\"/* not a comment\"#\n// @niridesk-window-rule {not json}\n";
    assert!(validate_custom_window_rules_kdl_text(after_raw_open_comment).is_err());
    let after_line_comment = "// /* not a block comment\n// @niridesk-window-rule {not json}\n";
    assert!(validate_custom_window_rules_kdl_text(after_line_comment).is_err());
    let after_escaped_nl = "node \"a\\\n\"\n// @niridesk-window-rule {not json}\n";
    assert!(validate_custom_window_rules_kdl_text(after_escaped_nl).is_err());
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

    // Invalid UTF-8 bytes in proxy drop-in -> rejected; exact MAX_AUDIT_CONFIG_BYTES user-env -> ok.
    let edge_root = TempDir::new("session-env-edge");
    fs::create_dir_all(edge_root.path().join("environment.d")).expect("create env dir");
    fs::write(edge_root.path().join(PROXY_DROPIN_REL_PATH), [0xFF_u8, 0xFE_u8, b'A'])
        .expect("write bad utf8 proxy");
    let exact_tail = "EDITOR=nvim\n";
    let exact_user_env = format!(
        "#{}\n{exact_tail}",
        "v".repeat(MAX_AUDIT_CONFIG_BYTES as usize - exact_tail.len() - 2)
    );
    assert_eq!(exact_user_env.len(), MAX_AUDIT_CONFIG_BYTES as usize);
    fs::write(edge_root.path().join(USER_ENV_DROPIN_REL_PATH), exact_user_env)
        .expect("write exact user-env");
    let edge = inspect_session_env_dropins(edge_root.path());
    assert_eq!(edge.present_ok, vec!["61-niridesk-user-env.conf"]);
    assert_eq!(edge.invalid, vec!["60-niridesk-proxy.conf"]);

    // Adversarial Bidi / Unicode WS / C0-DEL-C1 values never panic the inspector.
    let adv_root = TempDir::new("session-env-adv");
    fs::create_dir_all(adv_root.path().join("environment.d")).expect("create adv env dir");
    for ch in ALL_17_BIDI
        .into_iter()
        .chain(UNICODE_WS_18)
        .chain(c0_del_c1_chars())
    {
        let payload = format!("EDITOR=vim{ch}\n");
        fs::write(adv_root.path().join(USER_ENV_DROPIN_REL_PATH), payload)
            .expect("write adversarial user-env");
        let _ = inspect_session_env_dropins(adv_root.path());
    }
}

#[tokio::test]
async fn inspect_niri_guard_kdls_handles_symlinks_and_true_target_size_bounds() {
    let dir = TempDir::new("niri-guards");
    let niri_dir = dir.path().join("niri");
    let conf_dir = niri_dir.join("conf");
    let store_dir = dir.path().join("dotfiles");
    fs::create_dir_all(&conf_dir).expect("create conf dir");
    fs::create_dir_all(&store_dir).expect("create store dir");

    // Valid regular-file symlink (Stow / chezmoi layout) passes size & structure checks.
    let real_rules = store_dir.join("custom-window-rules.kdl");
    fs::write(&real_rules, "window-rule {}\n").expect("write valid rules target");
    symlink(&real_rules, conf_dir.join("custom-window-rules.kdl")).expect("symlink valid rules");

    // Symlink to an oversized target is rejected via `read_string_bounded_strict`'s fstat check.
    let huge_binds = store_dir.join("custom-binds.kdl");
    fs::write(
        &huge_binds,
        format!("// {}\n", "a".repeat(MAX_AUDIT_CONFIG_BYTES as usize + 1)),
    )
    .expect("write huge binds target");
    symlink(&huge_binds, conf_dir.join("custom-binds.kdl")).expect("symlink huge binds");

    // Dangling symlink and oversized regular file are rejected cleanly.
    symlink(store_dir.join("missing.kdl"), conf_dir.join("render-guard.kdl"))
        .expect("symlink dangling render guard");
    fs::write(
        conf_dir.join("workspaces.kdl"),
        format!("// {}\n", "w".repeat(MAX_AUDIT_CONFIG_BYTES as usize + 1)),
    )
    .expect("write huge workspaces");

    let audit = inspect_niri_guard_kdls(&niri_dir).await;
    assert!(audit.missing.is_empty());
    assert!(!audit.invalid.contains(&"custom-window-rules.kdl"));
    assert!(audit.invalid.contains(&"custom-binds.kdl"));
    assert!(audit.invalid.contains(&"render-guard.kdl"));
    assert!(audit.invalid.contains(&"workspaces.kdl"));
}
