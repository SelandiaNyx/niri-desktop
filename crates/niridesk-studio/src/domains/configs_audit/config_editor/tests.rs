//! Unit tests for `configs_audit::config_editor`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemOpsError;

use super::helpers::{
    LiveReloadOutcome, UndoErrorKind, can_edit_editor_buffer, can_save_editor_buffer,
    can_undo_editor_buffer, can_validate_editor_buffer, classify_undo_error,
    format_save_success_message, format_undo_success_message, should_apply_async_editor_result,
};


    #[test]
    fn async_editor_gating_and_read_error_locks_behave_safely() {
        assert!(should_apply_async_editor_result(
            4,
            4,
            Some("niri.layout"),
            "niri.layout"
        ));
        assert!(!should_apply_async_editor_result(
            5,
            4,
            Some("niri.layout"),
            "niri.layout"
        ));
        assert!(!should_apply_async_editor_result(
            4,
            4,
            Some("etc.fstab"),
            "niri.layout"
        ));
        assert!(!should_apply_async_editor_result(4, 4, None, "niri.layout"));

        // Read failure or read-only or busy must lock editing, saving, validating, and undoing.
        assert!(can_edit_editor_buffer(false, false, false, false));
        assert!(!can_edit_editor_buffer(true, false, false, false));
        assert!(!can_edit_editor_buffer(false, true, false, false));
        assert!(!can_edit_editor_buffer(false, false, true, false));
        assert!(!can_edit_editor_buffer(false, false, false, true));

        assert!(can_save_editor_buffer(false, false, false, false));
        assert!(!can_save_editor_buffer(true, false, false, false));
        assert!(!can_save_editor_buffer(false, false, true, false));
        assert!(!can_save_editor_buffer(false, false, false, true));

        assert!(can_validate_editor_buffer(false, false, false));
        assert!(!can_validate_editor_buffer(true, false, false));
        assert!(!can_validate_editor_buffer(false, true, false));
        assert!(!can_validate_editor_buffer(false, false, true));

        assert!(can_undo_editor_buffer(false, false, false, false, 2));
        assert!(!can_undo_editor_buffer(false, false, false, false, 0));
        assert!(!can_undo_editor_buffer(false, false, true, false, 2));
        assert!(!can_undo_editor_buffer(false, false, false, true, 2));
    }

    #[test]
    fn undo_error_classification_and_reload_copy_preserve_truth() {
        assert_eq!(
            classify_undo_error(&SystemOpsError::PermissionDenied("cancelled".into())),
            UndoErrorKind::CancelledOrDenied
        );
        assert_eq!(
            classify_undo_error(&SystemOpsError::Validation(
                "no saved backup found for niri.layout".into()
            )),
            UndoErrorKind::NoBackup
        );
        assert_eq!(
            classify_undo_error(&SystemOpsError::Validation("invalid syntax".into())),
            UndoErrorKind::Other
        );
        assert_eq!(
            classify_undo_error(&SystemOpsError::CommandFailed("helper crashed".into())),
            UndoErrorKind::Other
        );

        for loc in UiLocale::ALL {
            let (warn_ok, ok_msg) =
                format_save_success_message(false, &LiveReloadOutcome::Succeeded, loc);
            assert!(!warn_ok);
            validate_single_language_copy(loc, &ok_msg).unwrap();

            let (warn_fail, fail_msg) = format_save_success_message(
                false,
                &LiveReloadOutcome::Failed("ipc down".into()),
                loc,
            );
            assert!(warn_fail);
            assert!(fail_msg.contains("ipc down"));

            let (undo_warn, undo_msg) =
                format_undo_success_message(&LiveReloadOutcome::MissingTool("fcitx5-remote"), loc);
            assert!(!undo_warn);
            assert!(undo_msg.contains("fcitx5-remote"));
        }
    }
