//! Unit tests for the modular Notification & Calendar Drawer (`otp_extract`, `grouping`,
//! `dnd_schedule`, query filtering, keyboard action shortcuts, and GTK widget caching).

use std::collections::HashSet;

use niridesk_ipc::UiLocale;
use niridesk_sys::system_ops::notification_rules::DndScheduleConfig;
use niridesk_sys::{NewNotification, NotificationRow, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::dnd_schedule::{
    DndScheduleController, DndSnoozePreset, ensure_dnd_state, format_quiet_window,
    next_quiet_preset,
};
use super::grouping::{
    DisplayEntry, SYSTEM_GROUP_KEY, flatten_grouped_entries, group_notifications_by_app,
    normalize_group_key, prune_expanded_groups, toggle_group_expanded,
};
use super::otp_extract::extract_otp_code;
use super::*;

fn sample_row(
    id: i64,
    app_name: &str,
    summary: &str,
    body: &str,
    read: bool,
    urgency: u8,
) -> NotificationRow {
    NotificationRow {
        id,
        external_id: Some(id as u32),
        app_name: app_name.to_string(),
        app_icon: String::new(),
        summary: summary.to_string(),
        body: body.to_string(),
        category: String::new(),
        urgency,
        actions: Vec::new(),
        timestamp_ms: id * 1000,
        read,
    }
}

// -----------------------------------------------------------------------------
// Bilingual 2FA / OTP extraction true-positive tests
// -----------------------------------------------------------------------------

#[test]
fn otp_zh_standard_6_digit() {
    assert_eq!(
        extract_otp_code("短信通知", "您的验证码是 482913，5分钟内有效。"),
        Some("482913".to_string())
    );
}

#[test]
fn otp_zh_dynamic_4_digit() {
    assert_eq!(
        extract_otp_code("安全中心", "【银行】动态码：9042，请勿泄露给他人。"),
        Some("9042".to_string())
    );
}

#[test]
fn otp_zh_in_summary_and_8_digit_security_code() {
    assert_eq!(
        extract_otp_code("校验码 731528", "您正在登录新设备，请确认。"),
        Some("731528".to_string())
    );
    assert_eq!(
        extract_otp_code("", "本次登录安全码为 55102914，10 分钟内有效。"),
        Some("55102914".to_string())
    );
}

#[test]
fn otp_zh_alphanumeric_and_order_prefix_override() {
    assert_eq!(
        extract_otp_code("登录提醒", "您的动态口令: A7K9M2，请及时输入"),
        Some("A7K9M2".to_string())
    );
    assert_eq!(
        extract_otp_code("订单已发出", "您的登录验证码是 618429，感谢使用。"),
        Some("618429".to_string())
    );
}

#[test]
fn otp_en_2fa_and_google_g_prefix() {
    assert_eq!(
        extract_otp_code("GitHub", "Your 2FA verification code is 482913."),
        Some("482913".to_string())
    );
    assert_eq!(
        extract_otp_code("Google", "G-918273 is your Google verification code."),
        Some("918273".to_string())
    );
}

#[test]
fn otp_en_dashed_groups_and_pin_and_mfa() {
    assert_eq!(
        extract_otp_code("Discord", "Use OTP 482-913 to finish signing in."),
        Some("482913".to_string())
    );
    assert_eq!(
        extract_otp_code("Bank Alert", "One-time passcode: 1234-5678"),
        Some("12345678".to_string())
    );
    assert_eq!(
        extract_otp_code("Login", "Your PIN is 8420"),
        Some("8420".to_string())
    );
    assert_eq!(
        extract_otp_code("Auth", "Your MFA code: B4X9T2"),
        Some("B4X9T2".to_string())
    );
}

// -----------------------------------------------------------------------------
// Bilingual 2FA / OTP false-positive rejection tests
// -----------------------------------------------------------------------------

#[test]
fn otp_rejects_calendar_years() {
    assert_eq!(
        extract_otp_code("Release", "Verification update for 2025"),
        None
    );
    assert_eq!(
        extract_otp_code("Summary", "Your 2026 security review code"),
        None
    );
    assert_eq!(
        extract_otp_code("Archive", "OTP log 1999 archived"),
        None
    );
}

#[test]
fn otp_rejects_prices_and_currency_amounts() {
    assert_eq!(
        extract_otp_code("Billing", "Verification charge $1999 complete"),
        None
    );
    assert_eq!(
        extract_otp_code("账单", "验证码核验扣款 ¥2990 元成功"),
        None
    );
    assert_eq!(
        extract_otp_code("Receipt", "OTP billing total 1999.00 USD"),
        None
    );
}

#[test]
fn otp_rejects_phone_numbers() {
    assert_eq!(
        extract_otp_code("Support", "Verify by calling +86 138 0013 8000"),
        None
    );
    assert_eq!(
        extract_otp_code("Call", "Verification line 400-820-8820"),
        None
    );
    assert_eq!(
        extract_otp_code("Too Long", "Your OTP is 123456789012"),
        None
    );
}

#[test]
fn otp_rejects_urls_paths_and_hex_values() {
    assert_eq!(
        extract_otp_code("Link", "Verify at https://example.com/auth/482913 now"),
        None
    );
    assert_eq!(
        extract_otp_code("Debug", "Verification address 0x482913"),
        None
    );
}

#[test]
fn otp_rejects_non_otp_code_qualifiers() {
    assert_eq!(
        extract_otp_code("Build", "Process exited with exit code 4829"),
        None
    );
    assert_eq!(
        extract_otp_code("CI", "HTTP status code 5023 returned"),
        None
    );
    assert_eq!(
        extract_otp_code("Shipping", "Your zip code is 94107"),
        None
    );
    assert_eq!(
        extract_otp_code("Sale", "Use promo code 558899 at checkout"),
        None
    );
}

#[test]
fn otp_rejects_order_ids_and_cue_less_numbers() {
    assert_eq!(
        extract_otp_code("Shop", "Verify order #8839201"),
        None
    );
    assert_eq!(
        extract_otp_code("快递", "验证码通知前订单号 8839201 已发货"),
        None
    );
    assert_eq!(
        extract_otp_code("No Cue", "Random number 482913 in normal message"),
        None
    );
}

#[test]
fn otp_prefers_code_nearest_to_cue_and_skips_durations() {
    assert_eq!(
        extract_otp_code("", "有效时间 1800 秒，您的验证码为 394812。"),
        Some("394812".to_string())
    );
    assert_eq!(
        extract_otp_code("", "Your verification code 774102 expires in 300 seconds"),
        Some("774102".to_string())
    );
}

#[test]
fn otp_handles_multibyte_fullwidth_whitespace_without_panicking() {
    // `\u{3000}` is 3 UTF-8 bytes; slicing at `rfind_pos + 1` previously panicked on char boundary.
    assert_eq!(
        extract_otp_code("短信通知", "您的验证码是\u{3000}482913\u{3000}请勿泄露。"),
        Some("482913".to_string())
    );
    assert_eq!(
        extract_otp_code("安全验证", "\u{3000}动态码\u{3000}918273\u{3000}5分钟内有效"),
        Some("918273".to_string())
    );
    // Neighbor rejections separated by full-width whitespace must stay rejected and panic-free.
    assert_eq!(
        extract_otp_code("链接", "验证码详情\u{3000}https://example.com/auth/482913\u{3000}请查看"),
        None
    );
    assert_eq!(
        extract_otp_code("账单", "验证码核验\u{3000}¥2990\u{3000}元成功"),
        None
    );
    assert_eq!(
        extract_otp_code("快递", "验证码通知前订单号\u{3000}8839201\u{3000}已发货"),
        None
    );
    assert_eq!(
        extract_otp_code("支持", "Verify\u{3000}call\u{3000}+86\u{3000}138\u{3000}0013\u{3000}8000"),
        None
    );
}

// -----------------------------------------------------------------------------
// App grouping & collapse/expand state tests
// -----------------------------------------------------------------------------

#[test]
fn grouping_stacks_same_app_case_insensitively_and_preserves_recency() {
    let rows = vec![
        sample_row(10, "Discord", "Ping 1", "hi", false, 1),
        sample_row(9, "Cargo", "Build done", "ok", true, 0),
        sample_row(8, "discord", "Ping 2", "hey", false, 2),
        sample_row(7, "", "Kernel", "info", true, 0),
        sample_row(6, "  ", "Systemd", "reloaded", false, 1),
    ];

    let groups = group_notifications_by_app(&rows);
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].key, "discord");
    assert_eq!(groups[0].items.len(), 2);
    assert_eq!(groups[0].unread_count, 2);
    assert_eq!(groups[0].max_urgency, 2);
    assert!(groups[0].is_stack());

    assert_eq!(groups[1].key, "cargo");
    assert!(!groups[1].is_stack());

    assert_eq!(groups[2].key, SYSTEM_GROUP_KEY);
    assert_eq!(groups[2].items.len(), 2);
    assert_eq!(groups[2].unread_count, 1);
    assert_eq!(normalize_group_key("   "), SYSTEM_GROUP_KEY);
}

#[test]
fn grouping_flatten_collapse_and_expand_entries() {
    let rows = vec![
        sample_row(1, "Discord", "A", "", false, 1),
        sample_row(2, "Discord", "B", "", true, 1),
        sample_row(3, "Cargo", "C", "", true, 0),
    ];
    let groups = group_notifications_by_app(&rows);
    let mut expanded = HashSet::new();

    // Collapsed by default: Discord header + Cargo single
    let collapsed = flatten_grouped_entries(&groups, &expanded);
    assert_eq!(collapsed.len(), 2);
    assert!(matches!(
        collapsed[0],
        DisplayEntry::GroupHeader {
            expanded: false,
            ..
        }
    ));
    assert!(matches!(collapsed[1], DisplayEntry::Single(_)));

    // Expanded: Discord header + 2 members + Cargo single
    assert!(toggle_group_expanded(&mut expanded, "discord"));
    let opened = flatten_grouped_entries(&groups, &expanded);
    assert_eq!(opened.len(), 4);
    assert!(matches!(
        opened[0],
        DisplayEntry::GroupHeader { expanded: true, .. }
    ));
    assert!(matches!(opened[1], DisplayEntry::GroupMember { .. }));
    assert!(matches!(opened[2], DisplayEntry::GroupMember { .. }));
    assert!(matches!(opened[3], DisplayEntry::Single(_)));
}

#[test]
fn grouping_prune_removes_stale_keys_and_singleton_apps() {
    let rows = vec![
        sample_row(1, "Discord", "A", "", false, 1),
        sample_row(2, "Discord", "B", "", true, 1),
        sample_row(3, "Cargo", "C", "", true, 0),
    ];
    let groups = group_notifications_by_app(&rows);
    let mut expanded = HashSet::new();
    expanded.insert("discord".to_string());
    expanded.insert("cargo".to_string());
    expanded.insert("removed-app".to_string());

    prune_expanded_groups(&mut expanded, &groups);
    assert!(expanded.contains("discord"));
    assert!(!expanded.contains("cargo"));
    assert!(!expanded.contains("removed-app"));

    assert!(!toggle_group_expanded(&mut expanded, "discord"));
    assert!(expanded.is_empty());
}

#[test]
fn group_badge_formatting_is_single_language() {
    assert_eq!(format_group_badge(UiLocale::ZhCn, 2, 5), "2 未读 · 5 条");
    assert_eq!(format_group_badge(UiLocale::ZhCn, 0, 3), "3 条");
    assert_eq!(format_group_badge(UiLocale::EnUs, 2, 5), "2 unread · 5");
    assert_eq!(format_group_badge(UiLocale::EnUs, 0, 3), "3");
}

// -----------------------------------------------------------------------------
// DND snooze & quiet-hours helper tests
// -----------------------------------------------------------------------------

#[test]
fn dnd_snooze_presets_and_ensure_state_avoid_spurious_toggles() {
    assert_eq!(DndSnoozePreset::Off.duration_secs(), None);
    assert_eq!(DndSnoozePreset::Minutes30.duration_secs(), Some(1800));
    assert_eq!(DndSnoozePreset::Hours1.duration_secs(), Some(3600));
    assert_eq!(DndSnoozePreset::Hours2.duration_secs(), Some(7200));

    let (tx, mut rx) = mpsc::unbounded_channel();
    ensure_dnd_state(true, true, &tx);
    assert!(rx.try_recv().is_err());
    ensure_dnd_state(false, true, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
    ensure_dnd_state(true, false, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
}

#[test]
fn dnd_quiet_window_formatting_and_preset_cycling() {
    let sched = DndScheduleController::new(true);
    assert!(!sched.has_active_snooze_timer());
    assert_eq!(
        format_quiet_window(&DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 23 * 60,
            end_minute: 8 * 60,
        }),
        "23:00–08:00"
    );
    assert_eq!(
        format_quiet_window(&DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 9999,
            end_minute: 420,
        }),
        "23:59–07:00"
    );
    assert_eq!(next_quiet_preset(23 * 60, 8 * 60), (0, 8 * 60));
    assert_eq!(next_quiet_preset(0, 8 * 60), (60, 9 * 60));
    assert_eq!(next_quiet_preset(60, 9 * 60), (22 * 60, 7 * 60));
}

#[test]
fn dnd_quiet_hours_respects_manual_override_until_window_exit() {
    let sched = DndScheduleController::new(true);
    let cfg = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 23 * 60,
        end_minute: 8 * 60,
    };
    *sched.config.borrow_mut() = cfg.clone();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Entering quiet hours with DND initially off (no true->false transition) auto-enables DND.
    sched.observe_dnd_state_at(false, 23 * 60);
    assert!(!sched.quiet_manual_override.get());
    sched.evaluate_quiet_hours_at(&cfg, 23 * 60, false, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
    assert!(sched.quiet_auto_engaged.get());

    // Simulate DND turning on, then user manually disabling DND inside quiet hours (23:15).
    sched.observe_dnd_state_at(true, 23 * 60 + 1);
    assert!(!sched.quiet_manual_override.get());
    sched.observe_dnd_state_at(false, 23 * 60 + 15);
    assert!(sched.quiet_manual_override.get());
    assert!(!sched.quiet_auto_engaged.get());

    // Repeated ticks across the rest of the quiet window must NOT re-enable DND.
    for min in [23 * 60 + 16, 0, 2 * 60, 7 * 60 + 59] {
        sched.evaluate_quiet_hours_at(&cfg, min, false, &tx);
        assert!(rx.try_recv().is_err(), "must not re-enable DND at minute {min}");
    }

    // Exiting quiet hours (08:00) clears the latch cleanly without a spurious toggle.
    sched.evaluate_quiet_hours_at(&cfg, 8 * 60, false, &tx);
    assert!(!sched.quiet_manual_override.get());
    assert!(rx.try_recv().is_err());

    // Re-entering quiet hours next evening auto-enables DND again.
    sched.evaluate_quiet_hours_at(&cfg, 23 * 60, false, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
    assert!(sched.quiet_auto_engaged.get());

    // Re-enabling DND manually inside quiet hours clears any override latch too.
    sched.observe_dnd_state_at(false, 23 * 60 + 30);
    assert!(sched.quiet_manual_override.get());
    sched.observe_dnd_state_at(true, 23 * 60 + 35);
    assert!(!sched.quiet_manual_override.get());
}

#[test]
fn dnd_snooze_labels_are_strictly_localized() {
    for p in DndSnoozePreset::ALL {
        let zh = p.label(UiLocale::ZhCn);
        let en = p.label(UiLocale::EnUs);
        assert!(zh.chars().any(|c| !c.is_ascii() || c.is_ascii_digit()));
        assert!(en.is_ascii());
    }
}

// -----------------------------------------------------------------------------
// Existing selection/filter tests + GTK widget integration tests
// -----------------------------------------------------------------------------

#[test]
fn notification_selection_stepping_wraps_and_handles_empty() {
    assert_eq!(step_notification_selection(0, 0, 1), None);
    assert_eq!(step_notification_selection(0, 4, 1), Some(1));
    assert_eq!(step_notification_selection(3, 4, 1), Some(0));
    assert_eq!(step_notification_selection(0, 4, -1), Some(3));
    assert_eq!(step_notification_selection(9, 4, -1), Some(2));
}

#[test]
fn notification_filter_matches_app_summary_and_body_case_insensitively() {
    let rows = vec![
        sample_row(
            1,
            "Firefox",
            "Download Complete",
            "archlinux.iso saved",
            false,
            1,
        ),
        sample_row(
            2,
            "Cargo",
            "Build succeeded",
            "niridesk-shell finished",
            true,
            0,
        ),
    ];
    assert_eq!(filter_notifications_by_query(&rows, "").len(), 2);
    assert_eq!(filter_notifications_by_query(&rows, "FIREFOX")[0].id, 1);
    assert_eq!(filter_notifications_by_query(&rows, "succeeded")[0].id, 2);
    assert_eq!(filter_notifications_by_query(&rows, "archlinux")[0].id, 1);
    assert!(filter_notifications_by_query(&rows, "nonexistent").is_empty());
    assert_eq!(filter_notifications_by_query(&rows, "   ").len(), 2);
    assert_eq!(
        filter_notifications_by_query(&rows, "  NIRIDESK-SHELL ").len(),
        1
    );
    assert_eq!(
        format_drawer_unread_label(UiLocale::ZhCn, 2, "", 2, 2),
        "通知中心 · 共 2 条 · 2 未读"
    );
    assert_eq!(
        format_drawer_unread_label(UiLocale::ZhCn, 0, "", 12, 12),
        "通知中心 · 共 12 条"
    );
    assert_eq!(
        format_drawer_unread_label(UiLocale::EnUs, 0, "cargo", 1, 4),
        "1/4 Shown · 0 Unread"
    );
    assert_eq!(
        format_drawer_unread_label(UiLocale::ZhCn, 0, "cargo", 1, 4),
        "匹配 1/4 · 0 未读"
    );
}

#[test]
fn drawer_loads_all_notifications_beyond_legacy_24_cap() {
    const { assert!(MAX_DRAWER_CARDS >= 500) };
}

#[test]
fn drawer_reuses_unchanged_cards_groups_stacks_and_handles_number_shortcuts() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.NotifDrawerUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let id1 = store
            .insert_notification(&NewNotification {
                external_id: Some(1),
                app_name: "Alpha".to_string(),
                app_icon: "dialog-information-symbolic".to_string(),
                summary: "Your verification code is 482913".to_string(),
                body: "Expires soon".to_string(),
                category: "test".to_string(),
                urgency: 1,
                actions: vec![
                    ("open".to_string(), "Open".to_string()),
                    ("dismiss".to_string(), "Mute".to_string()),
                ],
                timestamp_ms: 1000,
                read: false,
            })
            .unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let drawer = NotificationDrawerSurface::new(&app, &model, ui_tx);

        let cal_before = drawer.cal_grid.first_child().unwrap();
        let key1 = format!("n:{id1}");
        let card1_before = drawer
            .render_ctx
            .rendered_cards
            .borrow()
            .get(&key1)
            .unwrap()
            .1
            .clone();

        // Adding a notification from a different app preserves `card1` widget instance and calendar.
        let id2 = model
            .store
            .insert_notification(&NewNotification {
                external_id: Some(2),
                app_name: "Beta".to_string(),
                app_icon: "dialog-information-symbolic".to_string(),
                summary: "Second".to_string(),
                body: "Body 2".to_string(),
                category: "test".to_string(),
                urgency: 1,
                actions: Vec::new(),
                timestamp_ms: 2000,
                read: false,
            })
            .unwrap();
        drawer.sync_from_model(&model);
        let cal_after = drawer.cal_grid.first_child().unwrap();
        let card1_after = drawer
            .render_ctx
            .rendered_cards
            .borrow()
            .get(&key1)
            .unwrap()
            .1
            .clone();
        assert_eq!(cal_before, cal_after);
        assert_eq!(card1_before, card1_after);
        assert!(
            drawer
                .render_ctx
                .rendered_cards
                .borrow()
                .contains_key(&format!("n:{id2}"))
        );

        // Adding a second Beta notification collapses both Beta entries into a stack header.
        let _id3 = model
            .store
            .insert_notification(&NewNotification {
                external_id: Some(3),
                app_name: "Beta".to_string(),
                app_icon: "dialog-information-symbolic".to_string(),
                summary: "Third".to_string(),
                body: "Body 3".to_string(),
                category: "test".to_string(),
                urgency: 2,
                actions: Vec::new(),
                timestamp_ms: 3000,
                read: false,
            })
            .unwrap();
        drawer.sync_from_model(&model);
        assert!(
            drawer
                .render_ctx
                .rendered_cards
                .borrow()
                .contains_key("g:beta")
        );

        // Selecting Alpha (`n:id1`) and pressing synthetic key '2' invokes its 2nd action ("dismiss").
        let alpha_idx = drawer
            .render_ctx
            .selectable_items
            .borrow()
            .iter()
            .position(|it| matches!(it, SelectableItem::Notification(n) if n.id == id1))
            .unwrap();
        drawer.render_ctx.selected_card_idx.set(alpha_idx);
        drawer.handle_synthetic_key(0x0032);
        match ui_rx.try_recv() {
            Ok(UiEvent::InvokeNotificationAction {
                db_id,
                action_key,
                ..
            }) => {
                assert_eq!(db_id, id1);
                assert_eq!(action_key, "dismiss");
            }
            _ => panic!("expected InvokeNotificationAction for synthetic key '2'"),
        }
    });
}

#[test]
fn adversarial_120x_16kib_otp_and_grouping_completes_under_5ms() {
    use std::time::Instant;

    let toxic_chunk =
        "<b>unclosed<&<span foreground='bad'>空间猫娘通知洪泛测试🧪👨‍👩‍👧‍👦\u{202e}<script>x</script></i> ";
    let mut big_16kib_body = String::with_capacity(16_800);
    while big_16kib_body.len() < 16_384 {
        big_16kib_body.push_str(toxic_chunk);
    }

    // Verify bounded head+tail OTP scanning still extracts codes at both ends of >16 KiB bodies.
    let head_otp = format!("您的验证码是 482913。{big_16kib_body}");
    let tail_otp = format!("{big_16kib_body} Your 2FA code is 918273.");
    assert_eq!(extract_otp_code("安全验证", &head_otp).as_deref(), Some("482913"));
    assert_eq!(extract_otp_code("Auth Alert", &tail_otp).as_deref(), Some("918273"));

    // Verify a 16 KiB unbroken non-whitespace payload never triggers O(N^2) scanning.
    let unbroken = "x".repeat(16_384);
    assert_eq!(extract_otp_code("notice", &unbroken), None);

    let rows: Vec<NotificationRow> = (0..120_i64)
        .map(|i| NotificationRow {
            id: i + 1,
            external_id: Some((i + 1) as u32),
            app_name: format!("niridesk-monkey-{}", i % 6),
            app_icon: "dialog-information-symbolic".to_string(),
            summary: format!("<b>未闭合标签<& #{i} 🧪🔥🐱 👩‍🔬🏳️‍🌈"),
            body: big_16kib_body.clone(),
            category: "test".to_string(),
            urgency: (i % 3) as u8,
            actions: vec![("default".to_string(), "打开".to_string())],
            timestamp_ms: 1_700_000_000_000 + i,
            read: false,
        })
        .collect();

    let started = Instant::now();
    let mut extracted = 0usize;
    for row in &rows {
        if extract_otp_code(&row.summary, &row.body).is_some() {
            extracted += 1;
        }
    }
    let groups = group_notifications_by_app(&rows);
    let elapsed = started.elapsed();

    assert_eq!(extracted, 0);
    assert_eq!(groups.len(), 6);
    // Enforce strict `< 5 ms` in release builds; allow `< 50 ms` in unoptimized debug builds
    // on noisy shared CI VMs while still immediately catching O(N^2) algorithmic regressions.
    let budget_ms: u128 = if cfg!(debug_assertions) { 50 } else { 5 };
    assert!(
        elapsed.as_millis() < budget_ms,
        "120x 16 KiB adversarial OTP + grouping took {} us (expected < {} us)",
        elapsed.as_micros(),
        budget_ms * 1000
    );
}
