//! Unit & fuzz tests for notification rule evaluation, SwayNC compatibility, bounded regex VM,
//! app-silencing upsert persistence, and quiet-hours DND wrap-around.

use std::fs;

use super::dnd_schedule::{
    DndScheduleConfig, MAX_DND_SCHEDULE_BYTES, load_dnd_schedule_from, save_dnd_schedule_to,
};
use super::engine::{
    NotificationEvalInput, NotificationRule, NotificationRuleAction, NotificationRuleEngine,
    silence_app_in_store, silence_app_rule_id, upsert_silence_app_rule,
};
use super::regex_vm::{CompiledPattern, validate_notification_regex};
use crate::db::StateStore;

#[test]
fn silence_app_upsert_escapes_metachars_and_is_idempotent() {
    let mut rules = Vec::new();
    let r1 = upsert_silence_app_rule(&mut rules, "Visual Studio (Code)").unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(r1.action, NotificationRuleAction::MuteToDrawer);

    // Repeated upsert (even different casing) updates in place instead of duplicating.
    let mut disabled = rules.clone();
    disabled[0].enabled = false;
    disabled[0].action = NotificationRuleAction::ShowNormal;
    let r2 = upsert_silence_app_rule(&mut disabled, "visual studio (code)").unwrap();
    assert_eq!(disabled.len(), 1);
    assert!(r2.enabled);
    assert_eq!(r2.action, NotificationRuleAction::MuteToDrawer);

    // Empty / whitespace-only app names are rejected cleanly.
    assert!(upsert_silence_app_rule(&mut rules, "   ").is_err());

    // Distinct non-ASCII app names get distinct IDs.
    let zh1 = silence_app_rule_id("微信");
    let zh2 = silence_app_rule_id("企业微信");
    assert_ne!(zh1, zh2);
}

#[test]
fn silence_app_in_store_persists_and_mutes_only_target_app() {
    let dir = std::env::temp_dir().join(format!("niridesk-notif-rule-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let json_path = dir.join("notification_rules.json");
    let mut store = StateStore::open_in_memory().unwrap();

    silence_app_in_store("app.chat+v2", Some(&mut store), Some(&json_path)).unwrap();
    let engine = NotificationRuleEngine::load(Some(&store), Some(&json_path));

    let muted = engine.evaluate(&NotificationEvalInput {
        app_name: "App.Chat+V2",
        summary: "Ping",
        body: "Hi",
        category: "",
        desktop_entry: "",
        urgency: 1,
    });
    assert!(!muted.show_popup && muted.archive_to_drawer);

    // Regex metachars must NOT match arbitrary characters (`appXchatYv2`).
    let unrelated = engine.evaluate(&NotificationEvalInput {
        app_name: "appXchatYv2",
        summary: "Ping",
        body: "Hi",
        category: "",
        desktop_entry: "",
        urgency: 1,
    });
    assert!(unrelated.show_popup && unrelated.archive_to_drawer);

    // Second silence call for same app keeps total rule count at 1.
    silence_app_in_store("app.chat+v2", Some(&mut store), Some(&json_path)).unwrap();
    assert_eq!(
        NotificationRuleEngine::load(Some(&store), Some(&json_path))
            .rules()
            .len(),
        1
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dnd_schedule_handles_midnight_wrap_and_corrupt_json() {
    // Midnight wrap-around: 23:00..08:00
    let night = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 23 * 60,
        end_minute: 8 * 60,
    };
    assert!(night.is_quiet_at_minute(23 * 60));
    assert!(night.is_quiet_at_minute(23 * 60 + 59));
    assert!(night.is_quiet_at_minute(0));
    assert!(night.is_quiet_at_minute(7 * 60 + 59));
    assert!(!night.is_quiet_at_minute(8 * 60));
    assert!(!night.is_quiet_at_minute(12 * 60));
    assert!(!night.is_quiet_at_minute(22 * 60 + 59));

    // Same-day window: 09:00..17:00
    let day = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 9 * 60,
        end_minute: 17 * 60,
    };
    assert!(!day.is_quiet_at_minute(8 * 60 + 59));
    assert!(day.is_quiet_at_minute(9 * 60));
    assert!(day.is_quiet_at_minute(16 * 60 + 59));
    assert!(!day.is_quiet_at_minute(17 * 60));

    // Zero-length or disabled window is always inactive.
    assert!(
        !DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 600,
            end_minute: 600,
        }
        .is_quiet_at_minute(600)
    );
    assert!(
        !DndScheduleConfig {
            quiet_hours_enabled: false,
            start_minute: 23 * 60,
            end_minute: 8 * 60,
        }
        .is_quiet_at_minute(0)
    );

    // Missing, corrupt, and oversized files safely fall back to default.
    let dir = std::env::temp_dir().join(format!("niridesk-dnd-sched-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dnd_schedule.json");
    assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());

    fs::write(&path, "{not valid json!!!").unwrap();
    assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());

    // Atomic save sanitizes out-of-range minutes and round-trips cleanly.
    let cfg = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 9999,
        end_minute: 420,
    };
    save_dnd_schedule_to(&path, &cfg).unwrap();
    let loaded = load_dnd_schedule_from(&path);
    assert!(loaded.quiet_hours_enabled);
    assert_eq!(loaded.start_minute, 1439);
    assert_eq!(loaded.end_minute, 420);

    let big = vec![b' '; (MAX_DND_SCHEDULE_BYTES + 16) as usize];
    fs::write(&path, big).unwrap();
    assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn swaync_notification_rule_engine_regex_persistence_and_notempty_work() {
    let mut store = StateStore::open_in_memory().unwrap();
    let rules = vec![
        NotificationRule {
            id: "mute-chat".to_string(),
            name: "Mute Discord & Vesktop".to_string(),
            enabled: true,
            app_name_regex: Some("^(?i)(discord|vesktop)$".to_string()),
            summary_regex: None,
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        },
        NotificationRule {
            id: "drop-spotify".to_string(),
            name: "Ignore Spotify Track Spam".to_string(),
            enabled: true,
            app_name_regex: Some("Spotify".to_string()),
            summary_regex: Some("Now Playing|正在播放".to_string()),
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::IgnoreCompletely,
        },
        NotificationRule {
            id: "promote-alert".to_string(),
            name: "Critical Build Failure".to_string(),
            enabled: true,
            app_name_regex: None,
            summary_regex: None,
            body_regex: Some("PANIC:\\s+\\d+".to_string()),
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::OverrideUrgency(2),
        },
        NotificationRule {
            id: "wildcard-category".to_string(),
            name: "Non-empty category only".to_string(),
            enabled: true,
            app_name_regex: None,
            summary_regex: None,
            body_regex: None,
            category_regex: Some(".*".to_string()),
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        },
    ];

    let engine = NotificationRuleEngine::new(rules);
    super::NotificationRulesSnapshot::open(&store,None).unwrap()
        .save(&mut store,&engine.rules()).unwrap();
    let reloaded = NotificationRuleEngine::load(Some(&store), None);

    // 1. Case-insensitive Discord -> MuteToDrawer
    let d1 = reloaded.evaluate(&NotificationEvalInput {
        app_name: "Vesktop",
        summary: "New DM",
        body: "hello",
        category: "",
        desktop_entry: "",
        urgency: 1,
    });
    assert!(!d1.show_popup && d1.archive_to_drawer);
    assert_eq!(d1.matched_rule_id.as_deref(), Some("mute-chat"));

    // 2. Spotify + Chinese alternation -> IgnoreCompletely
    let d2 = reloaded.evaluate(&NotificationEvalInput {
        app_name: "Spotify",
        summary: "正在播放 - World is Mine",
        body: "Hatsune Miku",
        category: "",
        desktop_entry: "",
        urgency: 0,
    });
    assert!(!d2.show_popup && !d2.archive_to_drawer);

    // 3. Body `\s+\d+` -> OverrideUrgency(2)
    let d3 = reloaded.evaluate(&NotificationEvalInput {
        app_name: "CI",
        summary: "Job Result",
        body: "Thread crashed with PANIC: 404",
        category: "",
        desktop_entry: "",
        urgency: 0,
    });
    assert!(d3.show_popup && d3.effective_urgency == 2);

    // 4. SwayNC NOTEMPTY: `.*` on `category = ""` MUST NOT match!
    let d4 = reloaded.evaluate(&NotificationEvalInput {
        app_name: "Calendar",
        summary: "Reminder",
        body: "Meeting in 5m",
        category: "",
        desktop_entry: "",
        urgency: 1,
    });
    assert!(d4.show_popup && d4.matched_rule_id.is_none());
}

#[test]
fn regex_depth_limit_and_scoped_flags_work() {
    // Deeply nested regex must fail cleanly without stack overflow
    let deep_re = format!("{}a{}", "(".repeat(200), ")".repeat(200));
    assert!(CompiledPattern::compile(&deep_re, true).is_err());

    // Scoped regex flags `(?i)`, `(?m)`, `(?s)` do NOT leak across group boundaries
    let scoped_ci = CompiledPattern::compile("^((?i)foo)bar$", false).unwrap();
    assert!(scoped_ci.is_match_notempty("FOObar"));
    assert!(!scoped_ci.is_match_notempty("FOOBAR"));

    let ml_pat = CompiledPattern::compile("(?m)^second$", false).unwrap();
    assert!(ml_pat.is_match_notempty("first\nsecond\nthird"));

    let dotall_pat = CompiledPattern::compile("(?s)a.b", false).unwrap();
    assert!(dotall_pat.is_match_notempty("a\nb"));
}

#[test]
fn validate_notification_regex_matches_runtime_compiler() {
    assert!(validate_notification_regex("").is_ok());
    assert!(validate_notification_regex("^(?i)(discord|vesktop)$").is_ok());
    assert!(validate_notification_regex(r"PANIC:\s+\d+").is_ok());
    assert!(validate_notification_regex("[a-z0-9_-]+").is_ok());
    assert!(validate_notification_regex("(?:foo|bar)").is_ok());

    // Reject unmatched delimiters, dangling quantifiers, unsupported PCRE2 lookarounds, and excessive nesting.
    assert!(validate_notification_regex("(unclosed").is_err());
    assert!(validate_notification_regex("extra)").is_err());
    assert!(validate_notification_regex("[unclosed").is_err());
    assert!(validate_notification_regex("*leading").is_err());
    assert!(validate_notification_regex("(?=lookahead)foo").is_err());
    assert!(
        validate_notification_regex(&format!("{}a{}", "(".repeat(80), ")".repeat(80))).is_err()
    );
}

#[test]
fn fuzz_notification_rules_never_panics() {
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
    let regex_tokens = [
        "(", ")", "[", "]", "{", "}", "?", "*", "+", "|", "^", "$", ".", "\\", "(?i)", "(?m)",
        "(?s)", "a", "Z", "\u{4E2D}", "\u{1F431}", "\0", "\\d", "0-9",
    ];

    for i in 0..650 {
        let mut pat = String::new();
        for _ in 0..((i % 24) + 1) {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            pat.push_str(regex_tokens[(seed >> 32) as usize % regex_tokens.len()]);
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        }

        let engine = NotificationRuleEngine::new(vec![NotificationRule {
            id: format!("fuzz-{i}"),
            name: "fuzz".into(),
            enabled: true,
            app_name_regex: Some(pat.clone()),
            summary_regex: Some(pat.clone()),
            body_regex: Some(pat.clone()),
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        }]);
        let _ = engine.evaluate(&NotificationEvalInput {
            app_name: &pat,
            summary: "line1\n\u{1F431}line2",
            body: &pat,
            category: "im.received",
            desktop_entry: "discord",
            urgency: (i % 4) as u8,
        });
    }
}

#[test]
fn load_dnd_schedule_degrades_on_symlinked_or_oversized_json() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-dnd-bounds-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::create_dir_all(&tmp);

    let real_file = tmp.join("real_dnd.json");
    let custom = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 120,
        end_minute: 360,
    };
    save_dnd_schedule_to(&real_file, &custom).unwrap();
    assert_eq!(load_dnd_schedule_from(&real_file), custom);

    let sym_file = tmp.join("sym_dnd.json");
    std::os::unix::fs::symlink(&real_file, &sym_file).unwrap();
    assert_eq!(
        load_dnd_schedule_from(&sym_file),
        DndScheduleConfig::default(),
        "symlinked dnd_schedule.json must be rejected via O_NOFOLLOW"
    );

    let huge_file = tmp.join("huge_dnd.json");
    fs::write(&huge_file, vec![b' '; (MAX_DND_SCHEDULE_BYTES as usize) + 1]).unwrap();
    assert_eq!(
        load_dnd_schedule_from(&huge_file),
        DndScheduleConfig::default(),
        "oversized dnd_schedule.json must degrade to defaults"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn rule_count_cap_id_bounds_and_canonical_17_char_bidi_sanitization() {
    use super::engine::build_silence_app_rule;
    use super::sanitize::{
        MAX_NOTIFICATION_RULE_ID_BYTES, MAX_NOTIFICATION_RULES, sanitize_notification_rule_label,
        sanitize_swaync_rule_id,
    };

    // Canonical 17-char Bidi/format set + whitespace-first control handling.
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let dirty = format!("  Slack\t{bidi_all}Chat\n\r\x07\x1bPro  ");
    assert_eq!(sanitize_notification_rule_label(&dirty, 64), "Slack Chat Pro");
    assert_eq!(sanitize_notification_rule_label(bidi_all, 64), "");

    let silenced = build_silence_app_rule(&dirty).unwrap();
    assert_eq!(silenced.name, "Slack Chat Pro");
    assert!(silenced.id.len() <= MAX_NOTIFICATION_RULE_ID_BYTES);
    assert!(build_silence_app_rule(bidi_all).is_err());
    assert!(build_silence_app_rule("bad\0app").is_err());
    assert!(build_silence_app_rule(&"a".repeat(200)).is_err());

    // Oversized ASCII slug must stay bounded under MAX_NOTIFICATION_RULE_ID_BYTES.
    let long_id = silence_app_rule_id(&"x".repeat(500));
    assert!(long_id.len() <= MAX_NOTIFICATION_RULE_ID_BYTES);
    let dirty_key_id = sanitize_swaync_rule_id(&format!("rule\u{202E}{}", "k".repeat(400)));
    assert!(dirty_key_id.len() <= MAX_NOTIFICATION_RULE_ID_BYTES);
    assert!(!dirty_key_id.chars().any(char::is_control));

    // Rule count cap enforced in `new()` and `upsert_silence_app_rule()`.
    let mut many: Vec<NotificationRule> = (0..(MAX_NOTIFICATION_RULES + 25))
        .map(|i| NotificationRule {
            id: format!("r-{i}"),
            name: format!("Rule {i}"),
            enabled: true,
            app_name_regex: None,
            summary_regex: None,
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::ShowNormal,
        })
        .collect();
    assert_eq!(
        NotificationRuleEngine::new(many.clone()).rules().len(),
        MAX_NOTIFICATION_RULES
    );
    many.truncate(MAX_NOTIFICATION_RULES);
    assert!(upsert_silence_app_rule(&mut many, "New App").is_err());
}

#[test]
fn dnd_schedule_wraps_minute_inputs_defaults_partial_json_and_sets_0600() {
    use std::os::unix::fs::PermissionsExt;

    let wrap = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 1439,
        end_minute: 0,
    };
    assert!(wrap.is_quiet_at_minute(1439));
    assert!(!wrap.is_quiet_at_minute(0));
    assert!(!wrap.is_quiet_at_minute(1438));
    // Minute-of-day wraps modulo 1440.
    assert!(wrap.is_quiet_at_minute(1440 + 1439));
    assert!(!wrap.is_quiet_at_minute(1440));

    // Out-of-range start/end clamp to 1439 inside is_quiet_at_minute.
    let clamped = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 5000,
        end_minute: 9000,
    };
    assert!(!clamped.is_quiet_at_minute(1439));

    let dir = std::env::temp_dir().join(format!(
        "niridesk-dnd-perm-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dnd_schedule.json");

    // Partial JSON object `{}` fills serde defaults cleanly.
    fs::write(&path, "{}").unwrap();
    assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());

    // Whitespace-only JSON degrades safely to default.
    fs::write(&path, "   \n\t  ").unwrap();
    assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());

    // Atomic save enforces owner-only 0600 permissions.
    save_dnd_schedule_to(&path, &wrap).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sanitize_helpers_cover_zero_cap_unicode_truncation_and_swaync_id_bounds() {
    use super::engine::escape_regex_literal;
    use super::sanitize::{
        MAX_NOTIFICATION_RULE_ID_BYTES, sanitize_notification_rule_label, sanitize_swaync_rule_id,
    };

    assert_eq!(sanitize_notification_rule_label("hello", 0), "");
    // Unicode whitespace collapses to single ASCII space; trailing space after cap is trimmed.
    assert_eq!(
        sanitize_notification_rule_label("ab\u{2003}cd\u{00A0}ef\u{3000}gh", 3),
        "ab"
    );
    // Multi-byte CJK/emoji truncation respects char boundaries, never panicking on UTF-8.
    assert_eq!(sanitize_notification_rule_label("你好🐱世界", 3), "你好🐱");

    // Valid keys up to exact 256-byte limit are preserved verbatim; 257-byte keys are hashed.
    let exact_id = "k".repeat(MAX_NOTIFICATION_RULE_ID_BYTES);
    assert_eq!(sanitize_swaync_rule_id(&exact_id), exact_id);
    let over_id = "k".repeat(MAX_NOTIFICATION_RULE_ID_BYTES + 1);
    let norm_over = sanitize_swaync_rule_id(&over_id);
    assert!(norm_over.starts_with("swaync-"));
    assert!(norm_over.len() <= MAX_NOTIFICATION_RULE_ID_BYTES);
    assert!(sanitize_swaync_rule_id("").starts_with("swaync-rule-"));
    assert!(sanitize_swaync_rule_id("\u{202E}\u{200B}").starts_with("swaync-rule-"));
    assert!(sanitize_swaync_rule_id("a\nb\x1bc\0d").starts_with("swaync-"));

    // All 12 regex metacharacters are escaped verbatim.
    assert_eq!(
        escape_regex_literal(r"\.*+?()[]^$|"),
        r"\\\.\*\+\?\(\)\[\]\^\$\|"
    );
}

#[test]
fn swaync_json_import_multiline_body_fault_isolation_and_store_clearing() {
    use super::engine::build_silence_app_rule;

    let swaync = serde_json::json!({
        "notification-visibility": {
            "not-an-object": "skip-me",
            "disabled-rule": { "state": "disabled", "app-name": ".*" },
            "ignored-beats-urgency": { "state": "ignored", "override-urgency": "critical", "app-name": "Spam" },
            "muted-beats-urgency": { "state": "muted", "override-urgency": "low", "app-name": "Noisy" },
            "promote-crit": { "state": "enabled", "override-urgency": "CRITICAL", "summary": "^alert$" },
            "unknown-urg": { "state": "enabled", "override-urgency": "extreme", "app-name": "Other" },
            "\u{202E}\x07": { "state": "muted", "app-name": "BidiApp", "body": "" }
        }
    });
    let imported = NotificationRuleEngine::from_swaync_json(&swaync);
    let rules = imported.rules();
    assert_eq!(rules.len(), 6);
    assert!(rules.iter().all(|r| !r.id.chars().any(char::is_control)));

    // Disabled rule is skipped; ignored beats override-urgency.
    let ign = imported.evaluate(&NotificationEvalInput {
        app_name: "Spam",
        summary: "x",
        body: "y",
        category: "",
        desktop_entry: "",
        urgency: 0,
    });
    assert!(!ign.show_popup && !ign.archive_to_drawer);

    // Body regex is non-multiline while summary regex IS multiline (SwayNC parity).
    let ml_engine = NotificationRuleEngine::new(vec![
        NotificationRule {
            id: "broken-re".into(),
            name: "Broken".into(),
            enabled: true,
            app_name_regex: Some("(unclosed".into()),
            summary_regex: None,
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::IgnoreCompletely,
        },
        NotificationRule {
            id: "body-no-ml".into(),
            name: "Body non-multiline".into(),
            enabled: true,
            app_name_regex: None,
            summary_regex: None,
            body_regex: Some("^second$".into()),
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        },
        NotificationRule {
            id: "sum-ml".into(),
            name: "Summary multiline".into(),
            enabled: true,
            app_name_regex: None,
            summary_regex: Some("^second$".into()),
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::OverrideUrgency(9),
        },
    ]);
    let d_body = ml_engine.evaluate(&NotificationEvalInput {
        app_name: "App",
        summary: "first\nsecond",
        body: "first\nsecond",
        category: "",
        desktop_entry: "",
        urgency: 7,
    });
    // Broken rule skipped; body `^second$` did NOT match multiline body; summary matched & clamped urgency to 2.
    assert_eq!(d_body.matched_rule_id.as_deref(), Some("sum-ml"));
    assert_eq!(d_body.effective_urgency, 2);

    // Exact MAX_SILENCE_APP_NAME_CHARS (128 CJK chars) succeeds; 129 fails.
    assert!(build_silence_app_rule(&"猫".repeat(128)).is_ok());
    assert!(build_silence_app_rule(&"猫".repeat(129)).is_err());

    // Saving empty list clears both SQLite and JSON so deleted rules are never resurrected.
    let dir = std::env::temp_dir().join(format!(
        "niridesk-notif-clear-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let json_path = dir.join("notification_rules.json");
    let mut store = StateStore::open_in_memory().unwrap();
    silence_app_in_store("ClearMe", Some(&mut store), Some(&json_path)).unwrap();
    assert_eq!(NotificationRuleEngine::load(Some(&store), Some(&json_path)).rules().len(), 1);
    super::NotificationRulesSnapshot::open(&store,Some(&json_path)).unwrap()
        .save(&mut store,&[]).unwrap();
    assert!(NotificationRuleEngine::load(Some(&store), Some(&json_path)).rules().is_empty());
    let _ = fs::remove_dir_all(&dir);
}
