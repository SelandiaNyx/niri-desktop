//! Unit & offscreen GTK4 tests for the modularized `AiDrawerSurface`, Markdown/context splitting,
//! single-language copy purity, and off-thread sanitized hardware diagnostics attachment.
//!
//! ## What This Module Owns
//! - Pure logic tests for [`split_content_segments`], [`localize_default_conv_title`],
//!   [`compose_prompt_with_hw_diagnostics`], and [`split_user_hw_diagnostics_context`].
//! - Offscreen GTK4 widget copy-purity verification across `UiLocale::ZhCn` and `UiLocale::EnUs`.
//! - Asynchronous off-thread verification that the `"硬件诊断"` / `"Diagnostics"` context chip
//!   invokes `niridesk_sys::device_tree::generate_sanitized_diagnostic_report()` off the GTK main
//!   loop and populates/attaches zero-PII diagnostics cleanly.

use std::time::{Duration, Instant};

use gio::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::chat_view::{
    ContentSegment, extract_first_code_block, format_reply_telemetry, localize_default_conv_title,
    split_content_segments,
};
use super::context_chips::{
    HW_DIAGNOSTICS_MARKER, MAX_PROMPT_CHIP_CLIPBOARD_BYTES, QuickPromptKind,
    build_quick_prompt_text, compose_prompt_with_hw_diagnostics, split_user_hw_diagnostics_context,
    truncate_clipboard_for_prompt,
};
use super::*;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::collect_widget_copy_strings;

#[test]
fn split_content_segments_separates_text_and_fenced_code_cleanly() {
    let md = "Intro line\n```rust\nfn main() {}\n```\nMiddle text\n```sh\necho hi";
    let segs = split_content_segments(md);
    assert_eq!(
        segs,
        vec![
            ContentSegment::Text("Intro line".to_string()),
            ContentSegment::Code("fn main() {}".to_string()),
            ContentSegment::Text("Middle text".to_string()),
            ContentSegment::Code("echo hi".to_string()),
        ]
    );
    assert!(split_content_segments("   \n```\n   \n```\n").is_empty());
}

#[test]
fn split_content_segments_and_conv_title_handle_edge_cases() {
    let multi = "```python\nprint('a')\n```\n\n```\nraw block\n```\nTrailing note";
    assert_eq!(
        split_content_segments(multi),
        vec![
            ContentSegment::Code("print('a')".to_string()),
            ContentSegment::Code("raw block".to_string()),
            ContentSegment::Text("Trailing note".to_string()),
        ]
    );
    assert_eq!(
        split_content_segments("Plain markdown reply"),
        vec![ContentSegment::Text("Plain markdown reply".to_string())]
    );
    assert_eq!(localize_default_conv_title("", UiLocale::ZhCn), "新对话");
    assert_eq!(
        localize_default_conv_title("New Chat", UiLocale::ZhCn),
        "新对话"
    );
    assert_eq!(
        localize_default_conv_title("新建对话", UiLocale::EnUs),
        "New Chat"
    );
    assert_eq!(
        localize_default_conv_title("Wayland IPC Debug", UiLocale::EnUs),
        "Wayland IPC Debug"
    );
}

#[test]
fn hw_diagnostics_prompt_composition_and_user_bubble_split_are_lossless() {
    let report = "# NiriDesk Sanitized Diagnostic Report\n## OS & Session\n- **OS**: Arch Linux";
    let composed = compose_prompt_with_hw_diagnostics("GPU decode fails", report);
    assert!(composed.starts_with("GPU decode fails\n\n"));
    assert!(composed.contains(HW_DIAGNOSTICS_MARKER));

    let (prompt_part, diag_part) = split_user_hw_diagnostics_context(&composed);
    assert_eq!(prompt_part, "GPU decode fails");
    assert_eq!(diag_part, Some(report));

    let report_only = compose_prompt_with_hw_diagnostics("", report);
    assert_eq!(
        split_user_hw_diagnostics_context(&report_only),
        ("", Some(report))
    );

    assert_eq!(
        split_user_hw_diagnostics_context("Regular question without attachment"),
        ("Regular question without attachment", None)
    );
}

#[test]
fn hw_diagnostics_chip_runs_off_thread_and_obeys_single_language_copy() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.AiDrawerUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let drawer = AiDrawerSurface::new(&app, &model, ui_tx);

        // Toggle the hardware diagnostics chip ON -> runs off-thread via gio::spawn_blocking
        drawer.chips.toggle_hw_diagnostics_for_test();
        let ctx = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while drawer.chips.cached_hw_report_for_test().is_none() && Instant::now() < deadline {
            let _ = ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(10));
        }

        let cached_report = drawer
            .chips
            .cached_hw_report_for_test()
            .expect("off-thread sanitized diagnostic report should resolve promptly");
        assert!(cached_report.contains("# NiriDesk Sanitized Diagnostic Report"));
        assert!(cached_report.contains("## CPU Topology"));
        assert!(cached_report.contains("## GPU Topology"));

        // Verify strict single-language copy across BOTH ZhCn and EnUs while diagnostics chip is Ready
        for locale in UiLocale::ALL {
            model.snapshot.locale = locale;
            drawer.sync_from_model(&model);
            for (widget_ctx, text) in collect_widget_copy_strings(&drawer.window) {
                assert_eq!(
                    validate_single_language_copy(locale, &text),
                    Ok(()),
                    "AiDrawer copy violation ({locale}) at {widget_ctx}: {text:?}"
                );
            }
        }

        // Submit empty prompt while hardware diagnostics chip is armed -> dispatches enriched prompt
        drawer.send_or_stop_btn.emit_clicked();
        let emitted = ui_rx
            .try_recv()
            .expect("expected UiEvent::AiSubmitPrompt from armed diagnostics chip");
        match emitted {
            UiEvent::AiSubmitPrompt { prompt, .. } => {
                assert!(prompt.contains(HW_DIAGNOSTICS_MARKER));
                assert!(prompt.contains("# NiriDesk Sanitized Diagnostic Report"));
            }
            _ => panic!("expected UiEvent::AiSubmitPrompt from armed diagnostics chip"),
        }

        // Toggle diagnostics ON and immediately submit BEFORE worker finishes -> async completion
        drawer.chips.toggle_hw_diagnostics_for_test();
        drawer
            .prompt_view
            .buffer()
            .set_text("检查硬件状态");
        drawer.send_or_stop_btn.emit_clicked();
        assert!(drawer.is_streaming(), "pending off-thread diagnostics should arm stop/cancel state");
        let async_deadline = Instant::now() + Duration::from_secs(5);
        let mut async_emitted = None;
        while async_emitted.is_none() && Instant::now() < async_deadline {
            let _ = ctx.iteration(false);
            if let Ok(ev) = ui_rx.try_recv() {
                async_emitted = Some(ev);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        match async_emitted.expect("expected async UiEvent::AiSubmitPrompt after worker completion")
        {
            UiEvent::AiSubmitPrompt { prompt, .. } => {
                assert!(prompt.starts_with("检查硬件状态\n\n"));
                assert!(prompt.contains(HW_DIAGNOSTICS_MARKER));
            }
            _ => panic!("expected UiEvent::AiSubmitPrompt after async diagnostics completion"),
        }
        assert!(drawer.cancel_active_stream(&model));
        assert!(!drawer.is_streaming());
    });
}

#[test]
fn extract_first_code_block_language_tagged_and_plain() {
    let md_rust = "Here is a fix:\n```rust\nfn answer() -> u32 {\n    42\n}\n```\nDone.";
    assert_eq!(
        extract_first_code_block(md_rust).as_deref(),
        Some("fn answer() -> u32 {\n    42\n}")
    );

    let md_plain = "Intro\n```\necho ok\n```\nLater\n```sh\necho second\n```";
    assert_eq!(extract_first_code_block(md_plain).as_deref(), Some("echo ok"));
}

#[test]
fn extract_first_code_block_skips_empty_fences_and_returns_none_without_code() {
    assert_eq!(extract_first_code_block(""), None);
    assert_eq!(extract_first_code_block("Plain text with `inline` code only."), None);
    assert_eq!(extract_first_code_block("```rust\n   \n\t\n```"), None);
    let skipped = "```json\n   \n```\n```toml\nkey = \"val\"\n```";
    assert_eq!(extract_first_code_block(skipped).as_deref(), Some("key = \"val\""));
}

#[test]
fn extract_first_code_block_handles_nested_backtick_fences() {
    let nested = "Example:\n````markdown\n# Title\n```rust\nfn main() {}\n```\nEnd\n````\nOutside";
    assert_eq!(
        extract_first_code_block(nested).as_deref(),
        Some("# Title\n```rust\nfn main() {}\n```\nEnd")
    );
    assert_eq!(
        split_content_segments(nested),
        vec![
            ContentSegment::Text("Example:".to_string()),
            ContentSegment::Code("# Title\n```rust\nfn main() {}\n```\nEnd".to_string()),
            ContentSegment::Text("Outside".to_string()),
        ]
    );
}

#[test]
fn extract_first_code_block_handles_unclosed_fence_at_eof() {
    let unclosed = "Partial stream:\n```python\ndef greet():\n    return 'hi'";
    assert_eq!(
        extract_first_code_block(unclosed).as_deref(),
        Some("def greet():\n    return 'hi'")
    );

    let nested_unclosed = "````md\n```sh\nls -la\n```";
    assert_eq!(
        extract_first_code_block(nested_unclosed).as_deref(),
        Some("```sh\nls -la\n```")
    );
}

#[test]
fn extract_first_code_block_preserves_indented_lines_and_closing_whitespace() {
    let indented = "  ```yaml  \n  key:\n    nested: true\n  ```   \nAfter";
    assert_eq!(
        extract_first_code_block(indented).as_deref(),
        Some("  key:\n    nested: true")
    );
}

#[test]
fn truncate_clipboard_for_prompt_caps_at_8kib_on_utf8_boundary() {
    let ascii_big = "a".repeat(MAX_PROMPT_CHIP_CLIPBOARD_BYTES + 2_048);
    let ascii_cut = truncate_clipboard_for_prompt(&ascii_big, MAX_PROMPT_CHIP_CLIPBOARD_BYTES);
    assert_eq!(ascii_cut.len(), MAX_PROMPT_CHIP_CLIPBOARD_BYTES);

    // 3-byte UTF-8 CJK characters: ensure truncation never splits inside a multi-byte char.
    let cjk_big = "喵".repeat(MAX_PROMPT_CHIP_CLIPBOARD_BYTES);
    let cjk_cut = truncate_clipboard_for_prompt(&cjk_big, MAX_PROMPT_CHIP_CLIPBOARD_BYTES);
    assert!(cjk_cut.len() <= MAX_PROMPT_CHIP_CLIPBOARD_BYTES);
    assert!(cjk_cut.len() > MAX_PROMPT_CHIP_CLIPBOARD_BYTES - 3);
    assert!(cjk_cut.chars().all(|c| c == '喵'));

    assert_eq!(truncate_clipboard_for_prompt("   trimmed   ", 64), "trimmed");
    assert_eq!(truncate_clipboard_for_prompt("   ", 64), "");
}

#[test]
fn build_quick_prompt_text_covers_all_kinds_with_and_without_clipboard() {
    let huge = "x".repeat(MAX_PROMPT_CHIP_CLIPBOARD_BYTES + 500);
    for locale in UiLocale::ALL {
        for kind in QuickPromptKind::ALL {
            let empty_prompt = build_quick_prompt_text(kind, None, locale);
            assert!(!empty_prompt.trim().is_empty());
            assert_eq!(
                validate_single_language_copy(locale, &empty_prompt),
                Ok(()),
                "empty quick prompt copy violation ({locale}, {kind:?}): {empty_prompt:?}"
            );

            let ws_prompt = build_quick_prompt_text(kind, Some("   \n\t  "), locale);
            assert_eq!(ws_prompt, empty_prompt);

            let clipped_prompt = build_quick_prompt_text(kind, Some(&huge), locale);
            if kind.reads_clipboard() {
                assert!(clipped_prompt.contains(&"x".repeat(MAX_PROMPT_CHIP_CLIPBOARD_BYTES)));
                assert!(!clipped_prompt.contains(&"x".repeat(MAX_PROMPT_CHIP_CLIPBOARD_BYTES + 1)));
            } else {
                assert!(!clipped_prompt.contains(&"x".repeat(16)));
            }
        }
    }
    assert!(QuickPromptKind::AuditSystem.arms_system_diagnostics());
    assert!(!QuickPromptKind::ExplainClipboard.arms_system_diagnostics());
    assert!(!QuickPromptKind::ExplainError.arms_system_diagnostics());
    assert!(!QuickPromptKind::RewriteConcise.arms_system_diagnostics());
}

#[test]
fn quick_prompt_chip_labels_and_tooltips_pass_strict_single_language_copy() {
    for locale in UiLocale::ALL {
        for kind in QuickPromptKind::ALL {
            assert_eq!(
                validate_single_language_copy(locale, kind.label(locale)),
                Ok(()),
                "label violation ({locale}, {kind:?})"
            );
            assert_eq!(
                validate_single_language_copy(locale, kind.tooltip(locale)),
                Ok(()),
                "tooltip violation ({locale}, {kind:?})"
            );
        }
    }
}

#[test]
fn format_reply_telemetry_passes_strict_single_language_copy_across_ranges() {
    for locale in UiLocale::ALL {
        for (chars, dur) in [
            (0, None),
            (128, None),
            (42, Some(0)),
            (42, Some(380)),
            (256, Some(1_000)),
            (1_024, Some(4_320)),
        ] {
            let formatted = format_reply_telemetry(chars, dur, locale);
            assert_eq!(
                validate_single_language_copy(locale, &formatted),
                Ok(()),
                "telemetry violation ({locale}): {formatted:?}"
            );
            assert!(formatted.contains(&chars.to_string()));
        }
    }
    assert_eq!(format_reply_telemetry(120, Some(45), UiLocale::ZhCn), "120 字 · 45 毫秒");
    assert_eq!(format_reply_telemetry(120, Some(1_420), UiLocale::ZhCn), "120 字 · 1.4 秒");
    assert_eq!(format_reply_telemetry(120, Some(45), UiLocale::EnUs), "120 chars · 45ms");
    assert_eq!(format_reply_telemetry(120, Some(1_420), UiLocale::EnUs), "120 chars · 1.4s");
    assert_eq!(format_reply_telemetry(120, None, UiLocale::ZhCn), "120 字");
    assert_eq!(format_reply_telemetry(120, None, UiLocale::EnUs), "120 chars");
}

#[test]
fn assistant_bubble_shows_copy_code_pill_only_when_code_exists_and_telemetry_badge() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.AiDrawerParityUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let drawer = AiDrawerSurface::new(&app, &model, ui_tx);

        let history = StateStore::open_in_memory().unwrap();
        let mgr = AiSessionManager::new(&history);
        let profile = model.ai_workspace.active_profile_entry().cloned().unwrap();

        for locale in UiLocale::ALL {
            let conv = mgr.create_conversation(&profile, "新对话").unwrap();
            let _ = mgr.record_user_prompt(&conv.id, tr(locale, "展示代码示例", "Show code"));
            let _ = mgr.record_assistant_reply(
                &conv.id,
                tr(locale, "这是一条纯文本回复。", "Plain text reply only."),
            );
            drawer.set_active_conversation_id(Some(conv.id.clone()));
            model.snapshot.locale = locale;
            model.store.chat = crate::state::storage::ChatPage::read(&history, Some(&profile), Some(&conv.id), None).unwrap();
            drawer.sync_from_model(&model);
            let texts: Vec<String> = collect_widget_copy_strings(&drawer.window)
                .into_iter()
                .map(|(_, t)| t)
                .collect();
            assert!(
                texts.iter().any(|t| t == tr(locale, "复制回复", "Copy Reply")),
                "missing Copy Reply pill in {locale}"
            );
            assert!(
                !texts.iter().any(|t| t == tr(locale, "复制代码", "Copy Code")),
                "unexpected Copy Code pill without fenced code block in {locale}"
            );
            assert!(
                texts
                    .iter()
                    .any(|t| t == tr(locale, "解释剪贴板", "Explain Clipboard")),
                "missing Explain Clipboard chip in {locale}"
            );

            // Record a reply containing a fenced code block and ensure Copy Code pill appears + passes copy audit.
            let _ = mgr.record_assistant_reply(
                &conv.id,
                tr(
                    locale,
                    "可查看配置文件：\n```\n/etc/os-release\n```",
                    "Inspect config:\n```\n/etc/os-release\n```",
                ),
            );
            model.store.chat = crate::state::storage::ChatPage::read(&history, Some(&profile), Some(&conv.id), None).unwrap();
            drawer.sync_from_model(&model);
            let pairs = collect_widget_copy_strings(&drawer.window);
            assert!(
                pairs
                    .iter()
                    .any(|(_, t)| t == tr(locale, "复制代码", "Copy Code")),
                "missing Copy Code pill with fenced code block in {locale}"
            );
            for (ctx, text) in pairs {
                assert_eq!(
                    validate_single_language_copy(locale, &text),
                    Ok(()),
                    "AiDrawer 2.0 copy violation ({locale}) at {ctx}: {text:?}"
                );
            }
            let _ = mgr.delete_conversation(&conv.id);
        }
    });
}

#[test]
fn record_reply_duration_evicts_oldest_message_id_at_cap() {
    use super::widgets_and_wire::{MAX_REPLY_DURATIONS_CACHE, record_reply_duration};

    let mut map = HashMap::new();
    for id in 1..=(MAX_REPLY_DURATIONS_CACHE as i64) {
        record_reply_duration(&mut map, id, id as u64 * 10);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&1), Some(&10));

    // Overwriting an existing key must NOT evict another entry.
    record_reply_duration(&mut map, 42, 999);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&1), Some(&10));
    assert_eq!(map.get(&42), Some(&999));

    // Inserting a new key at capacity evicts the smallest message_id (`1`).
    let next_id = MAX_REPLY_DURATIONS_CACHE as i64 + 1;
    record_reply_duration(&mut map, next_id, 555);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&1), None);
    assert_eq!(map.get(&next_id), Some(&555));
}

#[test]
fn chat_view_clamp_scroll_target_guards_non_finite_and_bounds() {
    use super::chat_view::clamp_scroll_target;

    assert_eq!(clamp_scroll_target(f64::NAN, 0.0, 500.0, 120.0), 0.0);
    assert_eq!(clamp_scroll_target(50.0, 10.0, f64::INFINITY, 120.0), 10.0);
    assert_eq!(clamp_scroll_target(f64::NEG_INFINITY, 0.0, 500.0, 120.0), 0.0);
    assert_eq!(clamp_scroll_target(999.0, 0.0, 500.0, 120.0), 380.0);
    assert_eq!(clamp_scroll_target(40.0, 20.0, 80.0, 200.0), 20.0);
    assert_eq!(clamp_scroll_target(125.0, 0.0, 500.0, 120.0), 125.0);
}
