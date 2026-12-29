//! Unit tests for notification app grouping, collapse/expand state, query filtering, keyboard
//! selection, GTK widget reuse, and adversarial OTP + grouping latency bounds.
//!
//! - **Owns**: Grouping, filtering, selection, drawer integration, and performance tests.
//! - **Does NOT own**: Bilingual OTP extraction rules or DND snooze/quiet-hours logic
//!   (`rules_and_dnd`).
//! - **Safety**: Uses `StateStore::open_in_memory()` and runs the single GTK widget test via
//!   `crate::run_on_gtk_test_thread` with graceful skip when no display is available.

use std::collections::HashSet;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NewNotification, NotificationRow, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use crate::state::{ShellModel, UiEvent};

use super::sample_row;
use super::super::grouping::{
    DisplayEntry, SYSTEM_GROUP_KEY, flatten_grouped_entries, group_notifications_by_app,
    normalize_group_key, prune_expanded_groups, toggle_group_expanded,
};
use super::super::otp_extract::extract_otp_code;
use super::super::{
    MAX_DRAWER_CARDS, NotificationDrawerSurface, SelectableItem, filter_notifications_by_query,
    format_drawer_unread_label, format_group_badge, step_notification_selection,
};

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
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let id1 = model.store
            .replace_notification(None, &NewNotification {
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
        // History alone grants no authority to invoke a D-Bus action.
        let lease = crate::notifications_dbus::NotificationLease::default();
        model.ext_id_to_db_id.insert(1, id1);
        model.active_dbus_ext_ids.insert(1, lease.clone());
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
            .replace_notification(None, &NewNotification {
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
            .replace_notification(None, &NewNotification {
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

        assert!(lease.retire());
        drawer.sync_from_model(&model);
        drawer.render_ctx.selected_card_idx.set(alpha_idx);
        drawer.handle_synthetic_key(0x0032);
        assert!(ui_rx.try_recv().is_err(), "an expired action must stay inert");
        assert!(matches!(
            &drawer.render_ctx.selectable_items.borrow()[alpha_idx],
            SelectableItem::Notification(n) if n.id == id1 && n.actions.is_empty()
        ));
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
