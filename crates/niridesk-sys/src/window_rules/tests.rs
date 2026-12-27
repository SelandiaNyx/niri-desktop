//! Unit tests for `niridesk_sys::window_rules` (regex syntax, KDL codec, staged validation,
//! notification history SQLite helpers, and oversize rejection).
//!
//! - **Safety boundaries**: Uses isolated temp directories; never mutates live Niri configs or
//!   dispatches desktop notifications.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::db::{NewNotification, StateStore};
use crate::system_ops::command_in_path;

use super::kdl_codec::{parse_custom_window_rules_from_kdl, upsert_custom_window_rules_in_kdl};
use super::persistence_and_notify::{
    MAX_CUSTOM_WINDOW_RULES_BYTES, build_notify_send_args, clear_notification_history_from,
    load_custom_window_rules, load_recent_notification_history_from, read_existing_file_and_mode,
    save_custom_window_rules_validated,
};
use super::validation::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER, CustomWindowRule,
    escape_kdl_string, validate_custom_window_rule, validate_window_rule_regex,
};

fn unique_temp_dir(prefix: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{ts}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn regex_validation_accepts_complex_niri_patterns_and_rejects_malformed() {
    for good in [
        r"^firefox$",
        r"(?i)^(discord|vesktop)$",
        r"^steam_app_\d{2,7}$",
        r"^(?i)(picture[- ]in[- ]picture|画中画)$",
        r"^com\.obsproject\.Studio$",
        r"[a-zA-Z0-9_-]+",
        r"(?i-s:foo.*?bar)",
        r"[]a]",
        r"[^]a]",
    ] {
        assert!(
            validate_window_rule_regex(good).is_ok(),
            "expected valid regex to pass: {good:?}"
        );
    }

    for bad in [
        "",
        "[unclosed",
        "(unclosed",
        "unmatched)",
        "*leading",
        "+leading",
        "?leading",
        "{2,3}",
        "a{5,2}",
        "a{unclosed",
        "a+*",
        "trailing\\",
        "has\nnewline",
        "has\0nul",
        "(?)",
    ] {
        assert!(
            validate_window_rule_regex(bad).is_err(),
            "expected malformed regex to fail: {bad:?}"
        );
    }
}

#[test]
fn custom_window_rule_validation_rejects_bounds_and_injection() {
    let valid = CustomWindowRule {
        id: "obs-privacy".into(),
        name: "OBS Studio Privacy".into(),
        app_id_regex: r#"^com\.obsproject\.Studio$"#.into(),
        title_regex: Some(r#"Main "Window""#.into()),
        open_floating: true,
        open_maximized: false,
        open_fullscreen: false,
        opacity: Some(0.95),
        block_out_from_screencast: true,
        default_column_width_proportion: Some(0.67),
        open_on_workspace: Some("work".into()),
        enabled: true,
    };
    assert!(validate_custom_window_rule(&valid).is_ok());

    for bad_opacity in [0.19, 1.01, f32::NAN, f32::INFINITY] {
        let mut r = valid.clone();
        r.opacity = Some(bad_opacity);
        assert!(validate_custom_window_rule(&r).is_err());
    }
    for bad_width in [0.19, 1.01, f32::NEG_INFINITY] {
        let mut r = valid.clone();
        r.default_column_width_proportion = Some(bad_width);
        assert!(validate_custom_window_rule(&r).is_err());
    }
    for bad_id in ["", "bad id", "bad/id", "bad\"id"] {
        let mut r = valid.clone();
        r.id = bad_id.into();
        assert!(validate_custom_window_rule(&r).is_err());
    }
    let mut bad_ws = valid.clone();
    bad_ws.open_on_workspace = Some("work\nopen-fullscreen true".into());
    assert!(validate_custom_window_rule(&bad_ws).is_err());

    // KDL string escaping handles quotes, backslashes, and tabs safely
    assert_eq!(escape_kdl_string(r#"foo\bar "baz""#), r#"foo\\bar \"baz\""#);
}

#[test]
fn custom_window_rules_kdl_round_trip_preserves_user_comments_and_disabled_rules() {
    let user_prefix = "\
// User comment outside managed block\n\
window-rule {\n\
    match app-id=\"^user-pinned$\"\n\
    open-maximized true\n\
}\n";

    let rules = vec![
        CustomWindowRule {
            id: "rule-1".into(),
            name: "Bitwarden Privacy".into(),
            app_id_regex: r#"^(?i)bitwarden$"#.into(),
            title_regex: Some("Vault \"Locked\"".into()),
            open_floating: true,
            open_maximized: false,
            open_fullscreen: false,
            opacity: Some(0.92),
            block_out_from_screencast: true,
            default_column_width_proportion: Some(0.5),
            open_on_workspace: Some("2".into()),
            enabled: true,
        },
        CustomWindowRule {
            id: "rule-2".into(),
            name: "Disabled Terminal Rule".into(),
            app_id_regex: "^Alacritty$".into(),
            title_regex: None,
            open_floating: false,
            open_maximized: true,
            open_fullscreen: false,
            opacity: Some(0.85),
            block_out_from_screencast: false,
            default_column_width_proportion: None,
            open_on_workspace: None,
            enabled: false,
        },
    ];

    let updated = upsert_custom_window_rules_in_kdl(user_prefix, &rules).unwrap();
    assert!(updated.contains("match app-id=\"^user-pinned$\""));
    assert!(updated.contains(CUSTOM_WINDOW_RULES_BEGIN_MARKER));
    assert!(updated.contains(CUSTOM_WINDOW_RULES_END_MARKER));
    assert!(updated.contains("block-out-from \"screen-capture\""));
    assert!(updated.contains("default-column-width { proportion 0.50; }"));
    assert!(updated.contains("// window-rule {"));

    let parsed = parse_custom_window_rules_from_kdl(&updated);
    assert_eq!(parsed, rules);

    // Clearing all managed rules strips ONLY the managed block and restores user content intact
    let cleared = upsert_custom_window_rules_in_kdl(&updated, &[]).unwrap();
    assert!(!cleared.contains(CUSTOM_WINDOW_RULES_BEGIN_MARKER));
    assert!(!cleared.contains(CUSTOM_WINDOW_RULES_END_MARKER));
    assert!(parse_custom_window_rules_from_kdl(&cleared).is_empty());
    assert_eq!(cleared, user_prefix);
}

#[tokio::test]
async fn save_custom_window_rules_validated_writes_atomically_and_blocks_invalid_tree() {
    let dir = unique_temp_dir("niridesk-win-rules-io");
    let niri_dir = dir.join("niri");
    let conf_dir = niri_dir.join("conf");
    fs::create_dir_all(&conf_dir).unwrap();

    fs::write(
        niri_dir.join("config.kdl"),
        "include optional=true \"conf/custom-window-rules.kdl\"\n",
    )
    .unwrap();

    let rules = vec![CustomWindowRule {
        id: "zed-layout".into(),
        name: "Zed Wide Column".into(),
        app_id_regex: r#"^dev\.zed\.Zed$"#.into(),
        title_regex: None,
        open_floating: false,
        open_maximized: false,
        open_fullscreen: false,
        opacity: Some(0.95),
        block_out_from_screencast: false,
        default_column_width_proportion: Some(0.67),
        open_on_workspace: Some("code".into()),
        enabled: true,
    }];

    save_custom_window_rules_validated(&niri_dir, &rules)
        .await
        .expect("valid custom window rule passes staged niri validate");

    let loaded = load_custom_window_rules(&niri_dir);
    assert_eq!(loaded, rules);

    let raw_on_disk = fs::read_to_string(conf_dir.join("custom-window-rules.kdl")).unwrap();
    assert!(raw_on_disk.contains("NiriDesk · Studio-Managed Custom Window Rules"));
    assert!(raw_on_disk.contains("default-column-width { proportion 0.67; }"));

    // Clearing back to empty preserves clean header comments and passes niri validate
    save_custom_window_rules_validated(&niri_dir, &[])
        .await
        .expect("clearing custom window rules leaves valid commented KDL");
    assert!(load_custom_window_rules(&niri_dir).is_empty());
    let after_clear = fs::read_to_string(conf_dir.join("custom-window-rules.kdl")).unwrap();
    assert!(after_clear.contains("NiriDesk · Studio-Managed Custom Window Rules"));

    // Broken root config.kdl rejects save before mutating custom-window-rules.kdl
    fs::write(
        niri_dir.join("config.kdl"),
        "unknown-niri-directive-should-fail 123\ninclude optional=true \"conf/custom-window-rules.kdl\"\n",
    )
    .unwrap();
    if command_in_path("niri") {
        let err = save_custom_window_rules_validated(&niri_dir, &rules).await;
        assert!(err.is_err(), "broken config tree must reject save");
        assert_eq!(
            fs::read_to_string(conf_dir.join("custom-window-rules.kdl")).unwrap(),
            after_clear
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn notification_history_sqlite_helpers_and_notify_send_args_work() {
    let dir = unique_temp_dir("niridesk-notif-hist");
    let db_path = dir.join("shell.db");

    // Missing DB returns empty vec gracefully
    assert!(
        load_recent_notification_history_from(&db_path, 20)
            .unwrap()
            .is_empty()
    );

    let store = StateStore::open_wal(&db_path).unwrap();
    store
        .insert_notification(&NewNotification {
            external_id: Some(1),
            app_name: "Steam".into(),
            app_icon: "steam".into(),
            summary: "Friend online".into(),
            body: "NiriDesk is now playing".into(),
            category: "presence".into(),
            urgency: 1,
            actions: Vec::new(),
            timestamp_ms: 1_700_000_001_000,
            read: false,
        })
        .unwrap();
    store
        .insert_notification(&NewNotification {
            external_id: Some(2),
            app_name: "NiriDesk Studio".into(),
            app_icon: "dialog-information-symbolic".into(),
            summary: "Rule Test".into(),
            body: "Testing notification routing".into(),
            category: "".into(),
            urgency: 2,
            actions: Vec::new(),
            timestamp_ms: 1_700_000_002_000,
            read: true,
        })
        .unwrap();
    drop(store);

    let rows = load_recent_notification_history_from(&db_path, 10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].app_name, "NiriDesk Studio");
    assert_eq!(rows[0].urgency, 2);
    assert_eq!(rows[1].app_name, "Steam");

    let cleared = clear_notification_history_from(&db_path).unwrap();
    assert_eq!(cleared, 2);
    assert!(
        load_recent_notification_history_from(&db_path, 10)
            .unwrap()
            .is_empty()
    );

    let args = build_notify_send_args("Discord", "New Ping", "Hello from NiriDesk", 2).unwrap();
    assert_eq!(
        args,
        vec![
            "-a",
            "Discord",
            "-u",
            "critical",
            "-i",
            "dialog-information-symbolic",
            "New Ping",
            "Hello from NiriDesk",
        ]
    );
    assert!(build_notify_send_args("", "Summary", "Body", 1).is_err());
    assert!(build_notify_send_args("App", "", "Body", 1).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn custom_window_rules_read_rejects_oversized_kdl() {
    let dir = unique_temp_dir("niridesk-window-rules-oversize");
    let path = dir.join("custom-window-rules.kdl");
    let big = vec![b'/'; MAX_CUSTOM_WINDOW_RULES_BYTES + 1];
    fs::write(&path, big).unwrap();
    assert!(read_existing_file_and_mode(&path).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn window_rules_security_bidi_quantifier_oversize_and_notify_guards() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        escape_kdl_string(&format!("ok{bidi_all}\x00\x1b\"x")),
        "ok\\\"x"
    );
    assert!(validate_window_rule_regex("a{2,3}*").is_err());
    assert!(validate_window_rule_regex("a{2,3}+").is_err());
    assert!(validate_window_rule_regex("a{2,3}{1,2}").is_err());
    assert!(validate_window_rule_regex("^app\u{202E}$").is_err());

    let bidi_rule = CustomWindowRule {
        id: "bidi-test".into(),
        name: "Bad\u{202E}Name".into(),
        app_id_regex: "^foo$".into(),
        title_regex: None,
        open_floating: false,
        open_maximized: false,
        open_fullscreen: false,
        opacity: Some(0.9),
        block_out_from_screencast: false,
        default_column_width_proportion: None,
        open_on_workspace: None,
        enabled: true,
    };
    assert!(validate_custom_window_rule(&bidi_rule).is_err());

    let oversized = "/".repeat(MAX_CUSTOM_WINDOW_RULES_BYTES + 1);
    assert!(parse_custom_window_rules_from_kdl(&oversized).is_empty());
    assert!(upsert_custom_window_rules_in_kdl(&oversized, &[]).is_err());

    assert!(build_notify_send_args("-a", "Summary", "Body", 1).is_err());
    assert!(build_notify_send_args("App", "--expire-time=0", "Body", 1).is_err());
    assert!(build_notify_send_args("App", "Sum\u{202E}", "Body", 1).is_err());
    assert!(build_notify_send_args("App", "Summary", "Body\u{2066}", 1).is_err());
    assert!(build_notify_send_args("App", "Summary", &"x".repeat(5000), 1).is_err());
}

#[test]
fn window_rules_validation_and_codec_boundary_cases() {
    // Regex length (512 ok, 513 err) and nesting depth (64 ok, 65 err) boundaries.
    assert!(validate_window_rule_regex(&"a".repeat(512)).is_ok());
    assert!(validate_window_rule_regex(&"a".repeat(513)).is_err());
    let depth_64 = format!("{}a{}", "(".repeat(64), ")".repeat(64));
    let depth_65 = format!("{}a{}", "(".repeat(65), ")".repeat(65));
    assert!(validate_window_rule_regex(&depth_64).is_ok());
    assert!(validate_window_rule_regex(&depth_65).is_err());
    assert!(validate_window_rule_regex("(?:unclosed").is_err());
    assert!(validate_window_rule_regex("(?i)").is_ok());
    assert!(validate_window_rule_regex("(?i-m)").is_ok());

    // Rule field exact bounds and whitespace normalization.
    let boundary_rule = CustomWindowRule {
        id: "r".repeat(64),
        name: "n".repeat(128),
        app_id_regex: "^ok$".into(),
        title_regex: Some("   ".into()),
        open_floating: false,
        open_maximized: false,
        open_fullscreen: false,
        opacity: Some(0.2),
        block_out_from_screencast: false,
        default_column_width_proportion: Some(1.0),
        open_on_workspace: Some("\t ".into()),
        enabled: true,
    };
    let normalized = validate_custom_window_rule(&boundary_rule).unwrap();
    assert_eq!(normalized.title_regex, None);
    assert_eq!(normalized.open_on_workspace, None);

    let mut over_id = boundary_rule.clone();
    over_id.id = "r".repeat(65);
    assert!(validate_custom_window_rule(&over_id).is_err());
    let mut over_name = boundary_rule.clone();
    over_name.name = "n".repeat(129);
    assert!(validate_custom_window_rule(&over_name).is_err());
    let mut over_ws = boundary_rule.clone();
    over_ws.open_on_workspace = Some("w".repeat(65));
    assert!(validate_custom_window_rule(&over_ws).is_err());
    let mut exact_ws = boundary_rule.clone();
    exact_ws.open_on_workspace = Some("w".repeat(64));
    assert!(validate_custom_window_rule(&exact_ws).is_ok());

    // Marker errors, duplicate IDs, CRLF marker preservation, and raw KDL fallback parsing.
    let dup_begin = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n{CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    let unmatched_end = format!("{CUSTOM_WINDOW_RULES_END_MARKER}\n");
    let unclosed_begin = format!("{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n");
    assert!(upsert_custom_window_rules_in_kdl(&dup_begin, &[]).is_err());
    assert!(upsert_custom_window_rules_in_kdl(&unmatched_end, &[]).is_err());
    assert!(upsert_custom_window_rules_in_kdl(&unclosed_begin, &[]).is_err());
    assert!(upsert_custom_window_rules_in_kdl("", &[normalized.clone(), normalized.clone()]).is_err());

    let crlf = format!(
        "window-rule {{ match app-id=\"^keep$\"; }}\r\n{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\r\n{CUSTOM_WINDOW_RULES_END_MARKER}\r\n"
    );
    let crlf_cleared = upsert_custom_window_rules_in_kdl(&crlf, &[]).unwrap();
    assert_eq!(crlf_cleared, "window-rule { match app-id=\"^keep$\"; }\r\n");

    let raw_fallback = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         window-rule {{\n\
             match app-id=r#\"^raw\\.app$\"# title=\"He said \\\"hi\\\"\"\n\
             opacity 1.50\n\
             default-column-width {{ proportion 0.10; }}\n\
             open-on-workspace \"dev\"\n\
         }}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    let parsed_raw = parse_custom_window_rules_from_kdl(&raw_fallback);
    assert_eq!(parsed_raw.len(), 1);
    assert_eq!(parsed_raw[0].app_id_regex, r"^raw\.app$");
    assert_eq!(parsed_raw[0].title_regex.as_deref(), Some("He said \"hi\""));
    assert_eq!(parsed_raw[0].opacity, None);
    assert_eq!(parsed_raw[0].default_column_width_proportion, None);
    assert_eq!(parsed_raw[0].open_on_workspace.as_deref(), Some("dev"));
}

#[test]
fn notify_args_and_history_boundary_cases() {
    // Urgency mapping: 0=low, 1=normal, 2=critical, >2 clamps to critical.
    assert_eq!(build_notify_send_args("App", "Sum", "", 0).unwrap()[3], "low");
    assert_eq!(build_notify_send_args("App", "Sum", "   ", 1).unwrap().len(), 7);
    assert_eq!(build_notify_send_args("App", "Sum", "line1\n\tline2", 99).unwrap()[3], "critical");
    assert!(build_notify_send_args("App", "Sum", "bell\x07", 1).is_err());
    assert!(build_notify_send_args("App", "Sum", "esc\x1b", 1).is_err());
    assert!(build_notify_send_args("App\nLine", "Sum", "", 1).is_err());
    assert!(build_notify_send_args("App", "Sum\tTab", "", 1).is_err());
    assert!(build_notify_send_args(&"a".repeat(128), &"s".repeat(256), &"b".repeat(4096), 2).is_ok());
    assert!(build_notify_send_args(&"a".repeat(129), "Sum", "", 1).is_err());
    assert!(build_notify_send_args("App", &"s".repeat(257), "", 1).is_err());
    assert!(build_notify_send_args("App", "Sum", &"b".repeat(4097), 1).is_err());

    // Missing DB clear returns Ok(0); limit=0 clamps to 1 row on populated DB.
    let dir = unique_temp_dir("niridesk-notif-bounds");
    let db_path = dir.join("shell.db");
    assert_eq!(clear_notification_history_from(&db_path).unwrap(), 0);
    let store = StateStore::open_wal(&db_path).unwrap();
    for i in 1..=2_u32 {
        store
            .insert_notification(&NewNotification {
                external_id: Some(i),
                app_name: format!("App{i}"),
                app_icon: "".into(),
                summary: format!("S{i}"),
                body: "".into(),
                category: "".into(),
                urgency: 1,
                actions: Vec::new(),
                timestamp_ms: 1_700_000_000_000 + i64::from(i),
                read: false,
            })
            .unwrap();
    }
    drop(store);
    let rows = load_recent_notification_history_from(&db_path, 0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].app_name, "App2");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn marker_scan_and_parser_ignore_nested_block_comments_and_multiline_strings() {
    let real_rule = CustomWindowRule {
        id: "real-rule".into(),
        name: "Real Rule".into(),
        app_id_regex: "^real$".into(),
        title_regex: None,
        open_floating: true,
        open_maximized: false,
        open_fullscreen: false,
        opacity: None,
        block_out_from_screencast: false,
        default_column_width_proportion: None,
        open_on_workspace: None,
        enabled: true,
    };
    let decoy_json = serde_json::to_string(&CustomWindowRule {
        id: "decoy".into(),
        name: "Decoy".into(),
        app_id_regex: "^decoy$".into(),
        ..real_rule.clone()
    })
    .unwrap();
    let real_block = super::kdl_codec::render_custom_window_rules_block(std::slice::from_ref(&real_rule)).unwrap();
    let doc = format!(
        "/* outer /* inner\n\
         {CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         */ still outer\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n\
         */\n\
         note \"\n\
         {CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         \"\n\
         raw-note r#\"\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n\
         \"#\n\
         // /* unclosed in line comment must not poison state\n\
         {real_block}"
    );
    let parsed = parse_custom_window_rules_from_kdl(&doc);
    assert_eq!(parsed, vec![real_rule.clone()]);

    // Decoy markers/metadata inside block comments and raw strings within the managed block are ignored.
    let inner_decoys = format!(
        "{CUSTOM_WINDOW_RULES_BEGIN_MARKER}\n\
         /* nested /* comment\n\
         // @niridesk-window-rule {decoy_json}\n\
         window-rule {{ match app-id=\"^decoy-c$\"; }}\n\
         */ */\n\
         raw-note r#\"\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n\
         // @niridesk-window-rule {decoy_json}\n\
         \"#\n\
         window-rule {{\n\
             match app-id=\"^kept$\"\n\
         }}\n\
         {CUSTOM_WINDOW_RULES_END_MARKER}\n"
    );
    let parsed_inner = parse_custom_window_rules_from_kdl(&inner_decoys);
    assert_eq!(parsed_inner.len(), 1);
    assert_eq!(parsed_inner[0].app_id_regex, "^kept$");
    assert_eq!(upsert_custom_window_rules_in_kdl(&doc, &[real_rule]).unwrap().matches(CUSTOM_WINDOW_RULES_BEGIN_MARKER).count(), 3);
}
