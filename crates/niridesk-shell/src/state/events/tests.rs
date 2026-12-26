//! Pure unit tests for `crate::state::events` hardening invariants.
//!
//! - **What this file owns**: Verification of `SecretBytes` full-capacity zeroization/redaction,
//!   empty-buffer safety, `OmniMode` cyclic navigation invariants, and `PowerActionKind`
//!   confirmation/badge/single-language copy guarantees.
//! - **Explicitly does NOT touch**: GTK widgets, Tokio runtime, or host filesystem state.
//! - **Note**: The pre-existing `secret_bytes_redacts_debug_output_and_extracts_cleanly` test
//!   remains verbatim in the parent `crates/niridesk-shell/src/state/tests.rs`.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::types::zeroize_vec_capacity;
use super::{OmniMode, PowerActionKind, SecretBytes};

#[test]
fn secret_bytes_zeroize_scrubs_buffer_and_redacts_debug_across_clone_and_empty() {
    let empty = SecretBytes::default();
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert_eq!(format!("{empty:?}"), "SecretBytes([REDACTED; 0 bytes])");

    // Empty `Vec::new()` has zero capacity and must not dereference its dangling pointer.
    let mut empty_buf = Vec::new();
    zeroize_vec_capacity(&mut empty_buf);
    assert!(empty_buf.is_empty());

    // Initialized bytes must be scrubbed to zero in place.
    let mut raw = b"ephemeral-polkit-passphrase".to_vec();
    let expected_len = raw.len();
    zeroize_vec_capacity(&mut raw);
    assert_eq!(raw.len(), expected_len);
    assert!(raw.iter().all(|&b| b == 0));

    // Cloned `SecretBytes` remain redacted and preserve exact payload length and contents.
    let original = SecretBytes::new(b"clone-safe-token".to_vec());
    let cloned = original.clone();
    for buf in [&original, &cloned] {
        let dbg_out = format!("{buf:?}");
        assert!(!dbg_out.contains("clone-safe-token"));
        assert!(dbg_out.contains("REDACTED"));
        assert!(dbg_out.contains("16 bytes"));
    }
    assert_eq!(cloned.into_vec(), b"clone-safe-token");
    assert_eq!(original.into_vec(), b"clone-safe-token");
}

#[test]
fn omni_mode_and_power_action_cycle_and_single_language_copy_invariants() {
    // Full forward/backward round-trips across all `OmniMode` entries.
    for mode in OmniMode::ALL {
        assert_eq!(mode.next().prev(), mode);
        assert_eq!(mode.prev().next(), mode);
        assert_eq!(mode.next().next().next().next(), mode);
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let label = mode.label(locale);
            assert!(!label.is_empty());
            assert!(
                validate_single_language_copy(locale, label).is_ok(),
                "OmniMode label failed single-language check for {locale:?}: {label:?}"
            );
        }
    }

    // Power action confirmation gating, uniqueness, and single-language badges/titles.
    let mut key_badges = HashSet::new();
    let mut zh_badges = HashSet::new();
    let mut icons = HashSet::new();
    for action in PowerActionKind::ALL {
        let expected_confirm = matches!(
            action,
            PowerActionKind::Logout | PowerActionKind::Reboot | PowerActionKind::PowerOff
        );
        assert_eq!(action.requires_confirmation(), expected_confirm);
        assert!(key_badges.insert(action.key_badge()));
        assert!(zh_badges.insert(action.display_badge(UiLocale::ZhCn)));
        assert!(icons.insert(action.icon_name()));

        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let badge = action.display_badge(locale);
            let title = action.title(locale);
            assert!(!badge.is_empty());
            assert!(!title.is_empty());
            assert!(
                validate_single_language_copy(locale, badge).is_ok(),
                "PowerActionKind badge failed single-language check for {locale:?}: {badge:?}"
            );
            assert!(
                validate_single_language_copy(locale, title).is_ok(),
                "PowerActionKind title failed single-language check for {locale:?}: {title:?}"
            );
        }
    }
    assert_eq!(key_badges.len(), PowerActionKind::ALL.len());
    assert_eq!(zh_badges.len(), PowerActionKind::ALL.len());
    assert_eq!(icons.len(), PowerActionKind::ALL.len());
}

#[test]
fn secret_bytes_zeroize_scrubs_spare_capacity_after_truncate() {
    let mut buf = vec![0xA5_u8; 64];
    let cap = buf.capacity();
    assert!(cap >= 64);
    buf.truncate(8);
    assert_eq!(buf.len(), 8);

    zeroize_vec_capacity(&mut buf);
    assert_eq!(buf.len(), 8);
    assert!(buf.iter().all(|&b| b == 0));

    // SAFETY: `zeroize_vec_capacity` wrote initialized `0u8` bytes across `0..buf.capacity()`,
    // `64 <= cap`, and `u8` has no drop glue or validity constraints beyond initialization.
    unsafe {
        buf.set_len(64);
    }
    assert!(buf.iter().all(|&b| b == 0));
}

#[test]
fn power_action_badge_scripts_match_locale_purity() {
    for action in PowerActionKind::ALL {
        let zh_badge = action.display_badge(UiLocale::ZhCn);
        assert!(
            zh_badge.chars().all(|c| c.is_ascii_digit()),
            "ZhCn badge must be pure digits, got {zh_badge:?}"
        );
        let en_badge = action.display_badge(UiLocale::EnUs);
        assert_eq!(en_badge.len(), 1);
        assert!(
            en_badge.chars().all(|c| c.is_ascii_uppercase()),
            "EnUs badge must be single uppercase ASCII keycap, got {en_badge:?}"
        );
    }
}
