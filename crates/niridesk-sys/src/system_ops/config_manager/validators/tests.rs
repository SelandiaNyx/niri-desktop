//! Unit tests for `config_manager::validators` (NUL guards, interior quotes, TOML multiline, diff).

use super::*;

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
