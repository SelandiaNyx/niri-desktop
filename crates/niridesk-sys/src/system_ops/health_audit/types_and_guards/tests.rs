//! Unit tests for `types_and_guards` submodules (`models`, `kdl_syntax`, and `env_and_kernel`).
//!
//! - **What this file owns**: Isolated temp-dir and pure unit tests for THP parsing/reading,
//!   `HealthAuditItem` bilingual accessors, `custom-window-rules.kdl` marker/metadata validation,
//!   and `environment.d` drop-in symlink/size/content checks.
//! - **Explicitly does NOT touch**: Live `/sys`, `/etc`, or user `$XDG_CONFIG_HOME` paths.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::MAX_AUDIT_CONFIG_BYTES;
use super::env_and_kernel::{
    MAX_THP_READ_BYTES, inspect_session_env_dropins, parse_transparent_hugepage_mode,
    read_transparent_hugepage_mode_from,
};
use super::kdl_syntax::validate_custom_window_rules_kdl_text;
use super::models::{AuditSeverity, HealthAuditItem};
use crate::arch_mirrors_bundle::USER_ENV_DROPIN_REL_PATH;
use crate::net_advanced::PROXY_DROPIN_REL_PATH;
use crate::window_rules::{CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER};

fn temp_test_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("nd-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn read_transparent_hugepage_mode_bounds_and_follows_symlinks() {
    let dir = temp_test_dir("thp-guard");

    let real = dir.join("enabled");
    fs::write(&real, "always [madvise] never\n").unwrap();
    assert_eq!(read_transparent_hugepage_mode_from(&real), "madvise");

    // Sysfs paths may traverse symlinks; `O_NOFOLLOW` must NOT be used here.
    let link = dir.join("enabled-link");
    symlink(&real, &link).unwrap();
    assert_eq!(read_transparent_hugepage_mode_from(&link), "madvise");

    // Oversized (> 4 KiB) files are rejected as unavailable.
    let huge = dir.join("huge");
    let mut payload = String::from("always [never] madvise ");
    payload.push_str(&"x".repeat(MAX_THP_READ_BYTES));
    fs::write(&huge, payload).unwrap();
    assert_eq!(read_transparent_hugepage_mode_from(&huge), "unavailable");

    // Directory and missing paths degrade to unavailable.
    assert_eq!(read_transparent_hugepage_mode_from(&dir), "unavailable");
    assert_eq!(
        read_transparent_hugepage_mode_from(&dir.join("missing")),
        "unavailable"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parse_transparent_hugepage_mode_handles_all_tokens() {
    assert_eq!(parse_transparent_hugepage_mode("[always] madvise never"), "always");
    assert_eq!(parse_transparent_hugepage_mode("always [madvise] never"), "madvise");
    assert_eq!(parse_transparent_hugepage_mode("always madvise [never]"), "never");
    assert_eq!(parse_transparent_hugepage_mode("always [defer] never"), "unknown");
    assert_eq!(parse_transparent_hugepage_mode(""), "unavailable");
}

#[test]
fn health_audit_item_bilingual_accessors_select_locale() {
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
}

#[test]
fn validate_custom_window_rules_kdl_checks_markers_and_metadata() {
    let valid = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{\"id\":\"ff\",\"name\":\"Firefox\",\"app_id_regex\":\"^firefox$\"}}\n\
         window-rule {{\n    match app-id=\"^firefox$\"\n}}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&valid).is_ok());

    let dup_begin = format!("{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n");
    assert!(validate_custom_window_rules_kdl_text(&dup_begin).is_err());

    let unmatched_end = format!("{CUSTOM_WINDOW_RULES_END_MARKER}\n");
    assert!(validate_custom_window_rules_kdl_text(&unmatched_end).is_err());

    let unclosed_begin = format!("{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n");
    assert!(validate_custom_window_rules_kdl_text(&unclosed_begin).is_err());

    let bad_meta = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         // @niridesk-window-rule {{\"id\":\"bad id!\"}}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    assert!(validate_custom_window_rules_kdl_text(&bad_meta).is_err());
}

#[test]
fn inspect_session_env_dropins_validates_regular_files_and_rejects_symlinks_or_oversize() {
    let dir = temp_test_dir("session-env");
    let empty = inspect_session_env_dropins(&dir);
    assert!(empty.present_ok.is_empty());
    assert!(empty.invalid.is_empty());

    let env_dir = dir.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();
    fs::write(dir.join(PROXY_DROPIN_REL_PATH), "HTTP_PROXY=http://127.0.0.1:7890\n").unwrap();
    fs::write(dir.join(USER_ENV_DROPIN_REL_PATH), "EDITOR=nvim\n").unwrap();

    let ok = inspect_session_env_dropins(&dir);
    assert_eq!(ok.present_ok, vec!["60-niridesk-proxy.conf", "61-niridesk-user-env.conf"]);
    assert!(ok.invalid.is_empty());

    // Replace user-env drop-in with an oversized file -> rejected.
    fs::write(
        dir.join(USER_ENV_DROPIN_REL_PATH),
        format!("EDITOR={}\n", "a".repeat(MAX_AUDIT_CONFIG_BYTES as usize + 1)),
    )
    .unwrap();
    // Replace proxy drop-in with a symlink -> rejected.
    let target = dir.join("proxy-target.conf");
    fs::write(&target, "HTTP_PROXY=http://127.0.0.1:7890\n").unwrap();
    fs::remove_file(dir.join(PROXY_DROPIN_REL_PATH)).unwrap();
    symlink(&target, dir.join(PROXY_DROPIN_REL_PATH)).unwrap();

    let bad = inspect_session_env_dropins(&dir);
    assert!(bad.present_ok.is_empty());
    assert_eq!(bad.invalid, vec!["60-niridesk-proxy.conf", "61-niridesk-user-env.conf"]);

    // Symlinked environment.d directory -> valid regular target still rejected.
    let sym_root = temp_test_dir("session-env-symdir");
    symlink(&env_dir, sym_root.join("environment.d")).unwrap();
    fs::write(dir.join(USER_ENV_DROPIN_REL_PATH), "EDITOR=nvim\n").unwrap();
    let sym_dir_res = inspect_session_env_dropins(&sym_root);
    assert!(sym_dir_res.present_ok.is_empty());
    assert_eq!(sym_dir_res.invalid, vec!["60-niridesk-proxy.conf", "61-niridesk-user-env.conf"]);

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&sym_root);
}

#[test]
fn validate_kdl_structural_syntax_rejects_excessive_raw_string_hashes() {
    use super::kdl_syntax::validate_kdl_structural_syntax;
    assert!(validate_kdl_structural_syntax("node r##\"hello\"##\n").is_ok());
    let too_many = format!("node r{}\"x\"{}\n", "#".repeat(128), "#".repeat(128));
    assert!(validate_kdl_structural_syntax(&too_many).is_err());
}
