//! Focused unit & offscreen lifecycle tests for `ai_drawer::{stream_state, sync}`.
//!
//! ## What This Module Owns
//! - Pure logic tests for session dropdown planning, layout spacing/transition clamping,
//!   single-language delete-button tooltips, reply-duration gating, and conversation-switch disarm
//!   rules.
//! - Offscreen GTK4 verification that conversation switching disarms delete confirmation,
//!   `Esc` cancels an active connecting state before signaling close, and `Drop` cleanly removes
//!   any pending disarm timer.

use std::time::Duration;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AiConversationRow, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::AiDrawerSurface;
use super::stream_state::{
    elapsed_millis_saturating, should_disarm_delete_on_conv_change, should_record_reply_duration,
};
use super::sync::{
    DRAWER_TRANSITION_MS, delete_btn_tooltip, drawer_transition_duration_ms, plan_session_dropdown,
    resolve_drawer_gap,
};
use crate::state::ShellModel;

fn sample_conv(id: &str, title: &str) -> AiConversationRow {
    AiConversationRow {
        id: id.to_string(),
        profile_id: "default".to_string(),
        title: title.to_string(),
        model: "test-model".to_string(),
        system_prompt: String::new(),
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

#[test]
fn drawer_gap_and_transition_duration_respect_bounds_and_reduced_motion() {
    assert_eq!(resolve_drawer_gap(0), 6);
    assert_eq!(resolve_drawer_gap(5), 6);
    assert_eq!(resolve_drawer_gap(8), 8);
    assert_eq!(resolve_drawer_gap(12), 12);
    assert_eq!(resolve_drawer_gap(64), 12);
    assert_eq!(resolve_drawer_gap(u16::MAX), 12);

    assert_eq!(drawer_transition_duration_ms(true), 0);
    assert_eq!(drawer_transition_duration_ms(false), DRAWER_TRANSITION_MS);
}

#[test]
fn delete_tooltip_passes_strict_single_language_copy_in_both_states() {
    for locale in UiLocale::ALL {
        for armed in [false, true] {
            let tip = delete_btn_tooltip(armed, locale);
            assert!(!tip.is_empty());
            assert_eq!(
                validate_single_language_copy(locale, tip),
                Ok(()),
                "delete tooltip copy violation ({locale}, armed={armed}): {tip:?}"
            );
        }
    }
    assert_ne!(
        delete_btn_tooltip(false, UiLocale::ZhCn),
        delete_btn_tooltip(true, UiLocale::ZhCn)
    );
    assert_ne!(
        delete_btn_tooltip(false, UiLocale::EnUs),
        delete_btn_tooltip(true, UiLocale::EnUs)
    );
}

#[test]
fn plan_session_dropdown_handles_empty_matching_stale_and_custom_titles() {
    let empty_zh = plan_session_dropdown(&[], Some("stale"), UiLocale::ZhCn);
    assert!(empty_zh.is_empty);
    assert_eq!(empty_zh.resolved_idx, 0);
    assert_eq!(empty_zh.active_id, None);
    assert_eq!(
        empty_zh.items,
        vec![(String::new(), "新对话".to_string())]
    );

    let empty_en = plan_session_dropdown(&[], None, UiLocale::EnUs);
    assert_eq!(
        empty_en.items,
        vec![(String::new(), "New Chat".to_string())]
    );

    let convs = vec![
        sample_conv("c1", "New Chat"),
        sample_conv("c2", "新建对话"),
        sample_conv("c3", "Wayland IPC Debug"),
    ];
    let matched = plan_session_dropdown(&convs, Some("c3"), UiLocale::ZhCn);
    assert!(!matched.is_empty);
    assert_eq!(matched.resolved_idx, 2);
    assert_eq!(matched.active_id.as_deref(), Some("c3"));
    assert_eq!(
        matched.items,
        vec![
            ("c1".to_string(), "新对话".to_string()),
            ("c2".to_string(), "新对话".to_string()),
            ("c3".to_string(), "Wayland IPC Debug".to_string()),
        ]
    );

    let stale = plan_session_dropdown(&convs, Some("missing"), UiLocale::EnUs);
    assert_eq!(stale.resolved_idx, 0);
    assert_eq!(stale.active_id.as_deref(), Some("c1"));
    assert_eq!(
        stale.items,
        vec![
            ("c1".to_string(), "New Chat".to_string()),
            ("c2".to_string(), "New Chat".to_string()),
            ("c3".to_string(), "Wayland IPC Debug".to_string()),
        ]
    );
}

#[test]
fn stream_state_pure_helpers_gate_duration_and_disarm_cleanly() {
    assert_eq!(elapsed_millis_saturating(Duration::from_millis(0)), 0);
    assert_eq!(elapsed_millis_saturating(Duration::from_millis(1_420)), 1_420);

    assert_eq!(should_record_reply_duration(None, Some(250)), Some(250));
    assert_eq!(should_record_reply_duration(None, None), None);
    assert_eq!(should_record_reply_duration(Some("err"), Some(250)), None);

    assert!(!should_disarm_delete_on_conv_change(None, None));
    assert!(!should_disarm_delete_on_conv_change(Some("a"), Some("a")));
    assert!(should_disarm_delete_on_conv_change(None, Some("a")));
    assert!(should_disarm_delete_on_conv_change(Some("a"), Some("b")));
    assert!(should_disarm_delete_on_conv_change(Some("a"), None));
}

#[test]
fn lifecycle_conv_switch_disarms_delete_and_escape_cancels_before_close() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.AiDrawerLifecycleUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        assert!(
            app.register(None::<&gio::Cancellable>).is_ok(),
            "test GTK application should register"
        );
        let store = match StateStore::open_in_memory() {
            Ok(store) => store,
            Err(err) => panic!("in-memory StateStore should open: {err}"),
        };
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let drawer = AiDrawerSurface::new(&app, &model, ui_tx);

        // Simulate armed delete confirmation, then switch conversation -> must disarm.
        drawer.set_active_conversation_id(Some("conv-a".to_string()));
        drawer.delete_armed.set(true);
        drawer.delete_chat_btn.add_css_class("destructive");
        drawer.set_active_conversation_id(Some("conv-b".to_string()));
        assert!(!drawer.delete_armed.get());
        assert!(!drawer.delete_chat_btn.has_css_class("destructive"));
        assert_eq!(drawer.active_conversation_id().as_deref(), Some("conv-b"));

        // First Esc cancels connecting state and keeps drawer open; second Esc signals close.
        drawer.set_connecting(true);
        assert!(drawer.is_streaming());
        assert!(!drawer.handle_synthetic_key(0xff1b, &model));
        assert!(!drawer.is_streaming());
        assert!(drawer.handle_synthetic_key(0xff1b, &model));
        assert!(!drawer.handle_synthetic_key(0x0061, &model));

        // Retain only copyable text for a failed write. A new conversation
        // cannot inherit it, even if a delayed live-flush callback was queued.
        let cancel = niridesk_sys::AiCancelHandle::default();
        drawer.begin_stream_ui("conv-b".into(), cancel.clone(), &model);
        drawer.append_stream_delta(true, "reasoning", &model);
        drawer.append_stream_delta(false, "未保存的回答", &model);
        drawer.finish_stream_ui(Some(super::ReplyFailure::Storage), &model);
        assert!(!drawer.is_streaming());
        assert_eq!(&*drawer.streaming.streaming_content.borrow(), "未保存的回答");
        assert!(drawer.streaming.streaming_reasoning.borrow().is_empty());
        drawer.reset_chat_context();
        assert!(drawer.streaming.streaming_content.borrow().is_empty());
        assert!(!cancel.is_cancelled());
        drawer.begin_stream_ui("conv-c".into(), cancel.clone(), &model);
        assert!(drawer.cancel_active_stream(&model));
        assert!(cancel.is_cancelled());

        // Ensure Drop removes any live disarm timer without panicking.
        let src = glib::timeout_add_local_once(Duration::from_secs(60), || {});
        *drawer.delete_arm_timer.borrow_mut() = Some(src);
        drop(drawer);
    });
}

#[test]
fn oversized_fence_count_keeps_text_but_bounds_widgets() {
    let input = "```\nx\n```\n".repeat(1000);
    let segments = super::chat_view::split_content_segments(&input);
    assert!(matches!(segments.as_slice(), [super::chat_view::ContentSegment::Text(text)] if text == &input));
}

#[test]
fn failed_turn_messages_remain_local_and_bilingual() {
    use super::ReplyFailure::*;
    for locale in [UiLocale::EnUs, UiLocale::ZhCn] {
        for error in [Unsent, Interrupted, Limit, Storage] {
            assert_eq!(validate_single_language_copy(locale, error.message(locale)), Ok(()));
        }
    }
}
