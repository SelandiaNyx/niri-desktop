//! Unit tests for `omniray::query_engine` command ranking, CJK fairness, clipboard filters,
//! extreme timestamp handling, and reverse-DNS window icon resolution.

use niridesk_sys::{StateStore, UserDesktopState};

use super::scoring::fuzzy_token_score;
use super::*;
use crate::surfaces::omniray::commands_catalog::OsActionKind;

#[test]
fn command_palette_prefix_and_normal_fuzzy_search_rank_cleanly() {
    // 1. Bare `>` returns all OS actions first, followed by Studio settings
    let all_cmds = query_command_palette_only("");
    assert!(all_cmds.len() >= 12 + 32);
    assert!(matches!(all_cmds.first(), Some(OmniItem::OsAction(_, _))));
    assert!(
        all_cmds
            .iter()
            .any(|i| matches!(i, OmniItem::StudioSetting(_)))
    );

    // 2. Bilingual query matching across OS actions & Studio cards
    let vpn_hits = query_command_palette_only("vpn");
    assert!(vpn_hits.iter().any(|i| matches!(
        i,
        OmniItem::StudioSetting(s) if s.card_id == "net-vpn"
    )));

    let scx_hits = query_command_palette_only("内核调度");
    assert!(scx_hits.iter().any(|i| matches!(
        i,
        OmniItem::StudioSetting(s) if s.card_id == "perf-scx-silicon"
    )));

    let lock_hits = query_command_palette_only("lock");
    assert!(matches!(
        lock_hits.first(),
        Some(OmniItem::OsAction(a, _)) if a.kind == OsActionKind::LockScreen
    ));

    // 3. Normal unified search merges `.desktop` apps with high-signal OS actions & settings
    let store = StateStore::open_in_memory().unwrap();
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = vec![DesktopAppEntry {
        desktop_id: "Alacritty.desktop".to_string(),
        desktop_path: std::path::PathBuf::from("/usr/share/applications/Alacritty.desktop"),
        name_en: "Alacritty".to_string(),
        name_zh: Some("Alacritty 终端".to_string()),
        generic_name: None,
        comment_en: Some("Terminal".to_string()),
        comment_zh: Some("终端".to_string()),
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: "alacritty".to_string(),
        exec_argv: vec!["alacritty".to_string()],
        working_dir: None,
        terminal: false,
        categories: vec!["System".to_string()],
        keywords: vec!["terminal".to_string()],
        startup_wm_class: None,
        prefers_dgpu: false,
    }];

    // Empty query keeps pure .desktop apps first
    let empty_apps = build_omni_items(&model, OmniMode::Apps, "");
    assert_eq!(empty_apps.len(), 1);
    assert!(matches!(empty_apps[0], OmniItem::App(_)));

    // Typing `alacritty` surfaces Alacritty #1 without command noise
    let app_hits = build_omni_items(&model, OmniMode::Apps, "alacritty");
    assert!(matches!(app_hits.first(), Some(OmniItem::App(_))));

    // Typing `锁屏` surfaces LockScreen action cleanly
    let zh_lock = build_omni_items(&model, OmniMode::Apps, "锁屏");
    assert!(matches!(
        zh_lock.first(),
        Some(OmniItem::OsAction(a, _)) if a.kind == OsActionKind::LockScreen
    ));

    // Typing `wireguard` surfaces net-vpn Studio setting cleanly
    let wg_hits = build_omni_items(&model, OmniMode::Apps, "wireguard");
    assert!(wg_hits.iter().any(|i| matches!(
        i,
        OmniItem::StudioSetting(s) if s.card_id == "net-vpn"
    )));

    // Bare `>` surfaces all OS actions + all Studio settings without truncation
    assert_eq!(all_cmds.len(), OS_ACTIONS.len() + STUDIO_SETTINGS.len());

    // Wave 5-6 Studio cards resolve cleanly in `>` command palette
    for (query, expected_card) in [
        ("flatpak", "pkg-flatpak-sandbox"),
        ("waydroid", "pkg-live-containers"),
        ("mirrorlist", "pkg-mirrorlist"),
        ("iommu", "perf-device-tree"),
        ("app-profiles", "perf-app-profiles"),
        ("磁盘读写", "perf-net-disk-io"),
        ("会话环境变量", "configs-user-env"),
        ("迁移包", "configs-portable-bundle"),
        ("coredump", "storage-snapper-coredump"),
        ("fwupd", "pkg-firmware-trust"),
        ("cups", "net-cups-printers"),
        ("wakeup", "perf-wakeup-sources"),
        ("accessibility", "appearance-accessibility"),
        ("rail modules", "appearance-rail-modules"),
        ("endurance", "perf-power-endurance"),
    ] {
        let hits = query_command_palette_only(query);
        assert!(
            hits.iter().any(|i| matches!(
                i,
                OmniItem::StudioSetting(s) if s.card_id == expected_card
            )),
            "expected '{expected_card}' for palette query '{query}'"
        );
    }
}

#[test]
fn power_prefixes_route_cleanly_and_os_action_live_badges_are_single_language() {
    use niridesk_design::validate_single_language_copy;

    assert_eq!(
        detect_power_prefix(OmniMode::Apps, ">lock"),
        PowerPrefix::Command
    );
    assert_eq!(
        detect_power_prefix(OmniMode::Apps, ":cat"),
        PowerPrefix::Emoji
    );
    assert_eq!(
        detect_power_prefix(OmniMode::Apps, ";date"),
        PowerPrefix::Snippet
    );
    assert_eq!(
        detect_power_prefix(OmniMode::Apps, ".notes"),
        PowerPrefix::File
    );
    assert_eq!(
        detect_power_prefix(OmniMode::Apps, "!firefox"),
        PowerPrefix::Process
    );
    assert_eq!(
        detect_power_prefix(OmniMode::Apps, "alacritty"),
        PowerPrefix::None
    );
    // Prefixes never hijack Clipboard mode search
    assert_eq!(
        detect_power_prefix(OmniMode::Clipboard, ":cat"),
        PowerPrefix::None
    );
    assert_eq!(
        detect_power_prefix(OmniMode::Clipboard, "!proc"),
        PowerPrefix::None
    );

    let store = StateStore::open_in_memory().unwrap();
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.snapshot.dnd_enabled = true;
    model.night_light_enabled = true;
    model.snapshot.audio_muted = true;

    for action in OS_ACTIONS {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            if let Some(badge) = action.live_state_badge(&model, loc) {
                assert_eq!(
                    validate_single_language_copy(loc, badge),
                    Ok(()),
                    "live badge '{badge}' failed purity for {:?} in {:?}",
                    action.kind,
                    loc
                );
            }
        }
    }
    let dnd_action = OS_ACTIONS
        .iter()
        .find(|a| a.kind == OsActionKind::ToggleDnd)
        .unwrap();
    assert_eq!(
        dnd_action.live_state_badge(&model, UiLocale::ZhCn),
        Some("已开启")
    );
    assert_eq!(
        dnd_action.live_state_badge(&model, UiLocale::EnUs),
        Some("ON")
    );

    let emoji_hits = build_omni_items(&model, OmniMode::Apps, ":fire");
    assert!(
        emoji_hits
            .iter()
            .any(|i| matches!(i, OmniItem::Emoji(e) if e.glyph == "🔥"))
    );

    let snip_cmd_hits = build_omni_items(&model, OmniMode::Apps, ";+ hi = hello world");
    assert!(matches!(
        snip_cmd_hits.first(),
        Some(OmniItem::SnippetCmd(_))
    ));
}

#[test]
fn clipboard_in_memory_filter_keeps_pinned_on_top_and_partitions_categories() {
    let mk = |id: i64, mime: &str, preview: Option<&str>, pinned: bool, ts: i64| {
        ClipboardSummary {
            id,
            mime_type: mime.to_string(),
            content_hash: format!("{id:064x}"),
            payload_len: preview.map_or(128, str::len),
            text_preview: preview.map(str::to_string),
            width: None,
            height: None,
            pinned,
            updated_at_ms: ts,
        }
    };

    let sample = vec![
        mk(1, "text/plain", Some("old pinned note"), true, 100),
        mk(2, "text/plain", Some("newer text note"), false, 500),
        mk(
            3,
            "text/plain",
            Some("https://niri.example.org/docs"),
            false,
            400,
        ),
        mk(4, "image/png", None, false, 600),
        mk(5, "text/plain", Some("javascript:alert(1)"), false, 300),
        mk(6, "text/plain", Some("http://localhost:8080"), true, 50),
    ];

    let all = filter_clipboard_summaries(&sample, "", ClipboardCategory::All, 20);
    let all_ids: Vec<i64> = all.iter().map(|r| r.id).collect();
    // Pinned rows strictly lead (sorted newest-first among themselves), then unpinned newest-first
    assert_eq!(all_ids, vec![1, 6, 4, 2, 3, 5]);

    let pinned = filter_clipboard_summaries(&sample, "", ClipboardCategory::Pinned, 20);
    assert_eq!(pinned.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1, 6]);

    let links = filter_clipboard_summaries(&sample, "", ClipboardCategory::Links, 20);
    assert_eq!(links.iter().map(|r| r.id).collect::<Vec<_>>(), vec![6, 3]);

    let images = filter_clipboard_summaries(&sample, "", ClipboardCategory::Images, 20);
    assert_eq!(images.iter().map(|r| r.id).collect::<Vec<_>>(), vec![4]);

    let text = filter_clipboard_summaries(&sample, "", ClipboardCategory::Text, 20);
    assert_eq!(text.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1, 2, 5]);

    // Case-insensitive query combined with category filter
    let q_links = filter_clipboard_summaries(&sample, "LOCALHOST", ClipboardCategory::Links, 20);
    assert_eq!(q_links.iter().map(|r| r.id).collect::<Vec<_>>(), vec![6]);
    let q_miss = filter_clipboard_summaries(&sample, "niri", ClipboardCategory::Text, 20);
    assert!(q_miss.is_empty());

    // Respects display limit
    let capped = filter_clipboard_summaries(&sample, "", ClipboardCategory::All, 2);
    assert_eq!(capped.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1, 6]);
}

#[test]
fn filter_clipboard_summaries_handles_zero_limit_mime_search_and_cjk_queries() {
    let sample = vec![
        ClipboardSummary {
            id: 1,
            mime_type: "text/plain;charset=utf-8".to_string(),
            content_hash: "1".repeat(64),
            payload_len: 12,
            text_preview: Some("你好世界".to_string()),
            width: None,
            height: None,
            pinned: false,
            updated_at_ms: 100,
        },
        ClipboardSummary {
            id: 2,
            mime_type: "image/png".to_string(),
            content_hash: "2".repeat(64),
            payload_len: 512,
            text_preview: None,
            width: Some(64),
            height: Some(64),
            pinned: false,
            updated_at_ms: 200,
        },
    ];
    assert!(filter_clipboard_summaries(&sample, "", ClipboardCategory::All, 0).is_empty());
    assert_eq!(
        filter_clipboard_summaries(&sample, "你好", ClipboardCategory::Text, 10)
            .iter()
            .map(|r| r.id)
            .collect::<Vec<_>>(),
        vec![1]
    );
    assert_eq!(
        filter_clipboard_summaries(&sample, "IMAGE/PNG", ClipboardCategory::All, 10)
            .iter()
            .map(|r| r.id)
            .collect::<Vec<_>>(),
        vec![2]
    );
}

#[test]
fn format_relative_time_handles_extreme_timestamps_and_window_icon_matches_rdns_tail() {
    assert!(format_relative_time(i64::MIN, i64::MAX, UiLocale::EnUs).ends_with("d ago"));
    assert_eq!(format_relative_time(2_000, 1_000, UiLocale::EnUs), "Just now");
    assert_eq!(format_relative_time(2_000, 1_000, UiLocale::ZhCn), "刚刚");

    let apps = vec![DesktopAppEntry {
        desktop_id: "firefox.desktop".to_string(),
        desktop_path: std::path::PathBuf::from("/usr/share/applications/firefox.desktop"),
        name_en: "Firefox".to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: Some("firefox".to_string()),
        exec_raw: "firefox".to_string(),
        exec_argv: vec!["firefox".to_string()],
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }];
    assert_eq!(resolve_window_icon("org.mozilla.firefox", &apps), Some("firefox"));
}

#[test]
fn fuzzy_scoring_penalizes_cjk_and_ascii_by_char_count_fairly() {
    let zh_prefix = fuzzy_token_score("锁屏设置", "锁屏", false);
    let en_prefix = fuzzy_token_score("lock", "lo", false);
    assert!(
        (zh_prefix - en_prefix).abs() < 1e-9,
        "expected equal char-count prefix scores: zh={zh_prefix} en={en_prefix}"
    );
    let zh_mid = fuzzy_token_score("桌面锁屏", "锁屏", false);
    let en_mid = fuzzy_token_score("ablo", "lo", false);
    assert!(
        (zh_mid - en_mid).abs() < 1e-9,
        "expected equal char-count position scores: zh={zh_mid} en={en_mid}"
    );
}

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(),
        exec_argv: vec![id.to_string()],
        working_dir: None,
        terminal: false,
        categories: vec!["System".to_string()],
        keywords: vec![keyword.to_string()],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn mk_test_shell_model(apps: Vec<DesktopAppEntry>) -> ShellModel {
    let store = StateStore::open_in_memory().expect("in-memory store");
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = apps;
    model
}

#[test]
fn omniray_v5_vercmp_ranks_calc_first_and_reports_epoch_ordering() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("vercmp-gui", "Vercmp GUI", "vercmp")]);
    let hits = build_omni_items(&model, OmniMode::Apps, "vercmp 1:2.0-1 2.5-1");
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for vercmp query, got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle);
    assert!(
        combined.contains('>'),
        "expected epoch 1:2.0-1 > 2.5-1 comparison, got: {combined}"
    );

    assert_eq!(
        effective_omni_mode(OmniMode::Apps, "=vercmp 1:2.0-1 2.5-1"),
        OmniMode::Calc
    );
    let eq_hits = build_omni_items(&model, OmniMode::Calc, "=vercmp 1:2.0-1 2.5-1");
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))));
}

#[test]
fn omniray_v5_exit_203_ranks_systemd_exec_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    for query in ["exit 203", "exitcode 203"] {
        let hits = build_omni_items(&model, OmniMode::Apps, query);
        let Some(OmniItem::Calc(eval)) = hits.first() else {
            panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
        };
        assert!(!eval.primary_output.is_empty());
        assert!(!eval.subtitle.is_empty());
        assert!(eval.color.is_none());
        let combined = format!("{} {}", eval.primary_output, eval.subtitle).to_ascii_uppercase();
        assert!(combined.contains("203"), "expected 203 in: {combined}");
        assert!(combined.contains("EXEC"), "expected EXEC in: {combined}");
    }
}

#[test]
fn omniray_v5_exit_137_ranks_sigkill_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    let hits = build_omni_items(&model, OmniMode::Apps, "exit 137");
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for 'exit 137', got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle).to_ascii_uppercase();
    assert!(combined.contains("137"), "expected 137 in: {combined}");
    assert!(
        combined.contains("SIGKILL") || combined.contains("KILL"),
        "expected SIGKILL/KILL in: {combined}"
    );
}

#[test]
fn omniray_v5_oncal_daily_ranks_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    for query in ["oncal daily", "oncalendar daily"] {
        let hits = build_omni_items(&model, OmniMode::Apps, query);
        let Some(OmniItem::Calc(eval)) = hits.first() else {
            panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
        };
        assert!(!eval.primary_output.is_empty());
        assert!(!eval.subtitle.is_empty());
        assert!(eval.color.is_none());
    }
}

#[test]
fn omniray_v5_oncal_weekday_range_ranks_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    let hits = build_omni_items(&model, OmniMode::Apps, "oncal Mon..Fri 09:00");
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for weekday oncal query, got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle);
    assert!(
        combined.contains("09:00") || combined.contains("9:00"),
        "expected schedule time 09:00 in: {combined}"
    );
}

#[test]
fn omniray_v5_bare_keywords_never_hijack_app_or_studio_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("vercmp", "vercmp", "package"),
        mk_test_desktop_app("exit", "exit", "shell"),
        mk_test_desktop_app("oncal", "oncal", "calendar"),
    ]);

    for bare in ["vercmp", "vercmp ", "exit", "exit ", "oncal", "oncal "] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare keyword '{bare}' must never emit Calc item: {hits:?}"
        );
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected matching app '{expected_name}' ranked #1 for bare '{bare}', got {hits:?}"
        );
    }

    for alias in ["exitcode", "oncalendar"] {
        let hits = build_omni_items(&model, OmniMode::Apps, alias);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare alias '{alias}' must never emit Calc item: {hits:?}"
        );
    }

    for palette_q in ["vercmp", "exit", "oncal", "exitcode", "oncalendar"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v5_clipboard_and_command_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "vercmp 1:2.0-1 2.5-1",
        "exit 203",
        "exit 137",
        "oncal daily",
        "oncal Mon..Fri 09:00",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode must ignore Omni-Ray v5 query '{q}'"
        );
        let cmd_q = format!(">{q}");
        let cmd_hits = build_omni_items(&model, OmniMode::Apps, &cmd_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette prefix must not emit Calc item for '{cmd_q}'"
        );
    }
}

#[test]
fn omniray_v6_ppi_ranks_calc_first_and_reports_density_and_logical_size() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ppi-tool", "PPI Tool", "ppi")]);
    let query = "ppi 3840x2160 27\"";
    let hits = build_omni_items(&model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle);
    assert!(
        combined.contains("163"),
        "expected ~163 PPI for 4K 27\", got: {combined}"
    );
    assert!(
        ["2560", "3072", "2194", "1920"]
            .iter()
            .any(|w| combined.contains(w))
            && ["1440", "1728", "1234", "1080"]
                .iter()
                .any(|h| combined.contains(h)),
        "expected logical viewport dimensions in: {combined}"
    );

    assert_eq!(
        effective_omni_mode(OmniMode::Apps, "=ppi 3840x2160 27\""),
        OmniMode::Calc
    );
    let eq_hits = build_omni_items(&model, OmniMode::Calc, "=ppi 3840x2160 27\"");
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))));
}

#[test]
fn omniray_v6_mask_converts_between_dotted_quad_and_cidr() {
    let model = mk_test_shell_model(Vec::new());

    let dotted_hits = build_omni_items(&model, OmniMode::Apps, "mask 255.255.255.0");
    let Some(OmniItem::Calc(dotted_eval)) = dotted_hits.first() else {
        panic!("expected top-ranked Calc item for 'mask 255.255.255.0', got {dotted_hits:?}");
    };
    assert!(!dotted_eval.primary_output.is_empty());
    assert!(!dotted_eval.subtitle.is_empty());
    assert!(dotted_eval.color.is_none());
    let dotted_combined = format!("{} {}", dotted_eval.primary_output, dotted_eval.subtitle);
    assert!(
        dotted_combined.contains("/24"),
        "expected /24 in: {dotted_combined}"
    );

    let cidr_hits = build_omni_items(&model, OmniMode::Apps, "mask /24");
    let Some(OmniItem::Calc(cidr_eval)) = cidr_hits.first() else {
        panic!("expected top-ranked Calc item for 'mask /24', got {cidr_hits:?}");
    };
    assert!(!cidr_eval.primary_output.is_empty());
    assert!(!cidr_eval.subtitle.is_empty());
    assert!(cidr_eval.color.is_none());
    let cidr_combined = format!("{} {}", cidr_eval.primary_output, cidr_eval.subtitle);
    assert!(
        cidr_combined.contains("255.255.255.0"),
        "expected 255.255.255.0 in: {cidr_combined}"
    );
}

#[test]
fn omniray_v6_freq_and_period_convert_cleanly() {
    let model = mk_test_shell_model(Vec::new());

    let freq_hits = build_omni_items(&model, OmniMode::Apps, "freq 240hz");
    let Some(OmniItem::Calc(freq_eval)) = freq_hits.first() else {
        panic!("expected top-ranked Calc item for 'freq 240hz', got {freq_hits:?}");
    };
    assert!(!freq_eval.primary_output.is_empty());
    assert!(!freq_eval.subtitle.is_empty());
    assert!(freq_eval.color.is_none());
    let freq_combined = format!("{} {}", freq_eval.primary_output, freq_eval.subtitle);
    assert!(
        freq_combined.contains("4.16") || freq_combined.contains("4.17"),
        "expected ~4.167 ms period for 240hz, got: {freq_combined}"
    );

    let period_hits = build_omni_items(&model, OmniMode::Apps, "period 16.667ms");
    let Some(OmniItem::Calc(period_eval)) = period_hits.first() else {
        panic!("expected top-ranked Calc item for 'period 16.667ms', got {period_hits:?}");
    };
    assert!(!period_eval.primary_output.is_empty());
    assert!(!period_eval.subtitle.is_empty());
    assert!(period_eval.color.is_none());
    let period_combined = format!("{} {}", period_eval.primary_output, period_eval.subtitle);
    assert!(
        period_combined.contains("60") || period_combined.contains("59.99"),
        "expected ~60 Hz for 16.667ms, got: {period_combined}"
    );
}

#[test]
fn omniray_v6_base_converts_hex_and_octal_literals() {
    let model = mk_test_shell_model(Vec::new());

    for (query, expected) in [("base 0xff", "255"), ("base 0o755", "493")] {
        let hits = build_omni_items(&model, OmniMode::Apps, query);
        let Some(OmniItem::Calc(eval)) = hits.first() else {
            panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
        };
        assert!(!eval.primary_output.is_empty());
        assert!(!eval.subtitle.is_empty());
        assert!(eval.color.is_none());
        let combined = format!("{} {}", eval.primary_output, eval.subtitle);
        assert!(
            combined.contains(expected),
            "expected '{expected}' for '{query}', got: {combined}"
        );
    }
}

#[test]
fn omniray_v6_bare_keywords_never_hijack_app_or_studio_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("ppi", "ppi", "display"),
        mk_test_desktop_app("dpi", "dpi", "display"),
        mk_test_desktop_app("mask", "mask", "network"),
        mk_test_desktop_app("netmask", "netmask", "network"),
        mk_test_desktop_app("freq", "freq", "timing"),
        mk_test_desktop_app("period", "period", "timing"),
        mk_test_desktop_app("base", "base", "radix"),
        mk_test_desktop_app("radix", "radix", "radix"),
    ]);

    for bare in [
        "ppi", "ppi ", "dpi", "mask", "mask ", "netmask", "freq", "freq ", "period", "base",
        "base ", "radix",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare keyword '{bare}' must never emit Calc item: {hits:?}"
        );
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected matching app '{expected_name}' ranked #1 for bare '{bare}', got {hits:?}"
        );
    }

    for palette_q in [
        "ppi", "dpi", "mask", "netmask", "freq", "period", "base", "radix",
    ] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v6_clipboard_and_command_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "ppi 3840x2160 27\"",
        "mask 255.255.255.0",
        "mask /24",
        "freq 240hz",
        "period 16.667ms",
        "base 0xff",
        "base 0o755",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode must ignore Omni-Ray v6 query '{q}'"
        );
        let cmd_q = format!(">{q}");
        let cmd_hits = build_omni_items(&model, OmniMode::Apps, &cmd_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette prefix must not emit Calc item for '{cmd_q}'"
        );
    }
}

#[test]
fn cmp_score_desc_driftsort_handles_interleaved_nan_infinities_and_finite_values() {
    assert_eq!(cmp_score_desc(0.0, f64::NAN), Ordering::Less);
    assert_eq!(cmp_score_desc(f64::MIN, f64::INFINITY), Ordering::Less);
    assert_eq!(cmp_score_desc(f64::MIN, f64::NEG_INFINITY), Ordering::Less);
    assert_eq!(cmp_score_desc(f64::NAN, f64::INFINITY), Ordering::Equal);
    assert_eq!(cmp_score_desc(f64::NAN, -f64::NAN), Ordering::Equal);

    let mut rows: Vec<(f64, u8, usize)> = vec![
        (f64::NAN, 1, 0),
        (120.5, 0, 1),
        (f64::INFINITY, 2, 2),
        (-10.0, 1, 3),
        (0.0, 0, 4),
        (f64::NEG_INFINITY, 0, 5),
        (-f64::NAN, 2, 6),
        (245.0, 0, 7),
        (120.5, 1, 8),
        (f64::MIN, 0, 9),
        (f64::NAN, 0, 10),
        (42.25, 2, 11),
        (-0.0, 0, 12),
        (f64::MAX, 1, 13),
        (f64::INFINITY, 0, 14),
        (120.5, 0, 15),
        (f64::MIN_POSITIVE, 1, 16),
        (f64::NEG_INFINITY, 1, 17),
        (-f64::NAN, 0, 18),
        (0.5, 2, 19),
        (f64::from_bits(1), 0, 20),
        (f64::NAN, 2, 21),
        (88.0, 1, 22),
        (-1e-12, 0, 23),
        (f64::INFINITY, 1, 24),
        (12.0, 0, 25),
        (f64::NEG_INFINITY, 2, 26),
        (245.0, 1, 27),
        (-250.0, 2, 28),
        (f64::NAN, 1, 29),
        (1.0, 0, 30),
        (-f64::MIN_POSITIVE, 2, 31),
    ];
    assert!(rows.len() >= 24);

    rows.sort_by(|a, b| {
        cmp_score_desc(a.0, b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let finite_count = rows.iter().take_while(|r| r.0.is_finite()).count();
    assert_eq!(finite_count, 20);
    assert!(rows[finite_count..].iter().all(|r| !r.0.is_finite()));

    for pair in rows[..finite_count].windows(2) {
        assert_ne!(cmp_score_desc(pair[0].0, pair[1].0), Ordering::Greater);
        if cmp_score_desc(pair[0].0, pair[1].0) == Ordering::Equal {
            assert!((pair[0].1, pair[0].2) <= (pair[1].1, pair[1].2));
        }
    }
    for pair in rows[finite_count..].windows(2) {
        assert!((pair[0].1, pair[0].2) <= (pair[1].1, pair[1].2));
    }
}
