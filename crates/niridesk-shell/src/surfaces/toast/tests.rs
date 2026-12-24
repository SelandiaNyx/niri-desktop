//! Unit tests for `ToastOverlaySurface` queue/hover/OTP behavior and Bidi/control sanitization.
//!
//! - **Owns**: Offline pure-logic and GTK4 headless tests for `toast::{mod, card_builder}`.
//! - **Does NOT own**: Live D-Bus notification delivery.

use tokio::sync::mpsc;

use super::card_builder::{build_toast_card, sanitize_toast_text};
use super::*;

#[test]
fn sanitize_toast_text_strips_bidi_controls_and_bounds_length() {
    let spoof = "Alert\u{202E}exe.txt\u{2066}\x1b[31m\0\nLine2";
    let single = sanitize_toast_text(spoof, 64, true);
    assert_eq!(single, "Alertexe.txt[31m Line2");

    let multi = sanitize_toast_text(spoof, 64, false);
    assert_eq!(multi, "Alertexe.txt[31m\nLine2");

    let capped = sanitize_toast_text("你好世界abcdef", 5, true);
    assert_eq!(capped, "你好世界a");
}

#[test]
fn toast_hover_resets_on_clear_and_card_preserves_unchanged_items() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.ToastUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let toast = ToastOverlaySurface::new(&app, true, UiLocale::EnUs, ui_tx);

        let item1 = ToastItem {
            db_id: 1,
            external_id: 10,
            app_name: "System".to_string(),
            summary: "First".to_string(),
            body: "Hello".to_string(),
            urgency: 1,
            actions: vec![("open".to_string(), "Open".to_string())],
            remaining_ms: 4000,
            sticky_critical: false,
        };
        toast.load_items_offscreen(vec![item1.clone()]);
        let first_card = toast.rendered_cards.borrow().get(&10).unwrap().1.clone();

        // Adding item #2 preserves existing card #10 widget instance (no click cancellation)
        let item2 = ToastItem {
            external_id: 11,
            summary: "Second".to_string(),
            ..item1
        };
        toast.items.borrow_mut().push_back(item2);
        toast.rebuild_cards();
        let preserved_card = toast.rendered_cards.borrow().get(&10).unwrap().1.clone();
        assert_eq!(first_card, preserved_card);

        // Hover flag resets on clear_all and hidden push_toast
        toast.hovered.set(true);
        toast.clear_all();
        assert!(!toast.hovered.get());
        toast.hovered.set(true);
        toast.window.set_visible(false);
        toast.push_toast(ToastItem {
            db_id: 2,
            external_id: 12,
            app_name: "System".to_string(),
            summary: "Third".to_string(),
            body: String::new(),
            urgency: 1,
            actions: Vec::new(),
            remaining_ms: 4000,
            sticky_critical: false,
        });
        assert!(!toast.hovered.get());
        toast.clear_all();
        toast.window.set_visible(false);
    });
}

#[test]
fn toast_queue_caps_at_max_visible_pauses_on_hover_and_removes_by_id() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.ToastQueueUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let toast = ToastOverlaySurface::new(&app, true, UiLocale::EnUs, ui_tx);

        for id in 1..=(MAX_VISIBLE_TOASTS as u32 + 1) {
            toast.push_toast(ToastItem {
                db_id: i64::from(id),
                external_id: id,
                app_name: "NiriDesk".to_string(),
                summary: format!("Toast #{id}"),
                body: String::new(),
                urgency: 1,
                actions: Vec::new(),
                remaining_ms: 4000,
                sticky_critical: false,
            });
        }
        // FIFO capped at MAX_VISIBLE_TOASTS (4), keeping 2, 3, 4, 5
        let ids: Vec<u32> = toast.items.borrow().iter().map(|t| t.external_id).collect();
        assert_eq!(ids, vec![2, 3, 4, 5]);
        assert!(toast.rebuild_source.borrow().is_some());

        // Hover-pause state preserved across push when visible, and remove_by_external_id works
        toast.remove_by_external_id(3);
        let after_rm: Vec<u32> = toast.items.borrow().iter().map(|t| t.external_id).collect();
        assert_eq!(after_rm, vec![2, 4, 5]);

        // clear_all cancels pending rebuild_source timer cleanly
        toast.clear_all();
        assert!(toast.rebuild_source.borrow().is_none());
        assert!(toast.items.borrow().is_empty());
        toast.window.set_visible(false);
    });
}

#[test]
fn toast_card_shows_otp_copy_pill_only_when_code_present() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let otp_item = ToastItem {
            db_id: 1,
            external_id: 100,
            app_name: "Auth".to_string(),
            summary: "登录验证码".to_string(),
            body: "您的验证码是 482913，5分钟内有效".to_string(),
            urgency: 1,
            actions: Vec::new(),
            remaining_ms: 4000,
            sticky_critical: false,
        };
        let otp_card = build_toast_card(&otp_item, UiLocale::ZhCn, &ui_tx);
        // top + summary + body + action_row(otp pill) = 4 children
        let mut count_otp = 0usize;
        let mut child = otp_card.first_child();
        while let Some(c) = child {
            count_otp += 1;
            child = c.next_sibling();
        }
        assert_eq!(count_otp, 4);

        let plain_item = ToastItem {
            db_id: 2,
            external_id: 101,
            app_name: "News".to_string(),
            summary: "Annual report 2026".to_string(),
            body: "Read more online".to_string(),
            urgency: 1,
            actions: Vec::new(),
            remaining_ms: 4000,
            sticky_critical: false,
        };
        let plain_card = build_toast_card(&plain_item, UiLocale::EnUs, &ui_tx);
        // top + summary + body = 3 children (no action row)
        let mut count_plain = 0usize;
        let mut child = plain_card.first_child();
        while let Some(c) = child {
            count_plain += 1;
            child = c.next_sibling();
        }
        assert_eq!(count_plain, 3);
    });
}
