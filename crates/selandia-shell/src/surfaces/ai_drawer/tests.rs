//! Unit & offscreen GTK4 tests for the modularized `AiDrawerSurface`, Markdown/context splitting,
//! single-language copy purity, and off-thread sanitized hardware diagnostics attachment.
//!
//! ## What This Module Owns
//! - Pure logic tests for [`split_content_segments`], [`localize_default_conv_title`],
//!   [`compose_prompt_with_hw_diagnostics`], and [`split_user_hw_diagnostics_context`].
//! - Offscreen GTK4 widget copy-purity verification across `UiLocale::ZhCn` and `UiLocale::EnUs`.
//! - Asynchronous off-thread verification that the `"硬件诊断"` / `"Diagnostics"` context chip
//!   invokes `selandia_sys::device_tree::generate_sanitized_diagnostic_report()` off the GTK main
//!   loop and populates/attaches zero-PII diagnostics cleanly.

use std::time::{Duration, Instant};

use gio::prelude::*;
use selandia_design::validate_single_language_copy;
use selandia_ipc::UiLocale;
use selandia_sys::{StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::chat_view::{ContentSegment, localize_default_conv_title, split_content_segments};
use super::context_chips::{
    HW_DIAGNOSTICS_MARKER, compose_prompt_with_hw_diagnostics, split_user_hw_diagnostics_context,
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
    let report = "# Selandia Nyx Sanitized Diagnostic Report\n## OS & Session\n- **OS**: Arch Linux";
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
        if gtk4::init().is_err() {
            return;
        }

        let app = gtk4::Application::builder()
            .application_id("com.selandianyx.Shell.AiDrawerUnit")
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
        assert!(cached_report.contains("# Selandia Nyx Sanitized Diagnostic Report"));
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
                assert!(prompt.contains("# Selandia Nyx Sanitized Diagnostic Report"));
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
