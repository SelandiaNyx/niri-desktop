//! Unit tests for `studio_core` slice concatenation, boundary order, and locale accessors.
//!
//! # Responsibilities
//! - Verifies `STUDIO_SETTINGS_CORE` preserves exact submodule counts, ordering, unique valid
//!   `card_id` values, and coverage of `Home` + Domains 1..=5 after the modular split.
//! - Verifies `StudioSettingEntry` locale accessors (`title`, `subtitle`, `badge`) and strict
//!   single-language copy purity across both locales.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale, is_valid_studio_card_id};

use super::STUDIO_SETTINGS_CORE;
use super::audio_and_network::ENTRIES_AUDIO_AND_NETWORK;
use super::home_and_appearance::ENTRIES_HOME_AND_APPEARANCE;
use super::wallpapers_and_display::ENTRIES_WALLPAPERS_AND_DISPLAY;

#[test]
fn studio_core_concat_preserves_counts_order_and_domain_coverage() {
    assert_eq!(ENTRIES_HOME_AND_APPEARANCE.len(), 18);
    assert_eq!(ENTRIES_WALLPAPERS_AND_DISPLAY.len(), 15);
    assert_eq!(ENTRIES_AUDIO_AND_NETWORK.len(), 14);
    assert_eq!(STUDIO_SETTINGS_CORE.len(), 47);

    // Ordering invariants across submodule boundaries.
    assert_eq!(STUDIO_SETTINGS_CORE[0].card_id, "home-onboarding");
    assert_eq!(STUDIO_SETTINGS_CORE[5].card_id, "home-launchpad");
    assert_eq!(STUDIO_SETTINGS_CORE[6].card_id, "appearance-preview");
    assert_eq!(STUDIO_SETTINGS_CORE[17].card_id, "appearance-terminal");
    assert_eq!(STUDIO_SETTINGS_CORE[18].card_id, "wallpapers-gallery");
    assert_eq!(STUDIO_SETTINGS_CORE[23].card_id, "wallpapers-smart-policies");
    assert_eq!(STUDIO_SETTINGS_CORE[24].card_id, "display-canvas");
    assert_eq!(STUDIO_SETTINGS_CORE[32].card_id, "default-apps-media");
    assert_eq!(STUDIO_SETTINGS_CORE[33].card_id, "audio-master");
    assert_eq!(STUDIO_SETTINGS_CORE[39].card_id, "capture-ocr-swatches");
    assert_eq!(STUDIO_SETTINGS_CORE[40].card_id, "net-wifi");
    assert_eq!(STUDIO_SETTINGS_CORE[46].card_id, "net-remote");

    let mut seen = HashSet::with_capacity(STUDIO_SETTINGS_CORE.len());
    for entry in STUDIO_SETTINGS_CORE {
        assert!(
            is_valid_studio_card_id(entry.card_id),
            "invalid card_id {}",
            entry.card_id
        );
        assert!(
            seen.insert(entry.card_id),
            "duplicate card_id {}",
            entry.card_id
        );
    }

    for tab in [
        StudioTab::Home,
        StudioTab::Appearance,
        StudioTab::Wallpapers,
        StudioTab::DisplayInput,
        StudioTab::AudioCapture,
        StudioTab::NetworkRemote,
    ] {
        assert!(
            STUDIO_SETTINGS_CORE.iter().any(|e| e.tab == tab),
            "STUDIO_SETTINGS_CORE missing coverage for {tab:?}"
        );
    }
}

#[test]
fn studio_core_entries_preserve_locale_accessors_and_copy_purity() {
    for entry in STUDIO_SETTINGS_CORE {
        assert_eq!(entry.title(UiLocale::ZhCn), entry.title_zh);
        assert_eq!(entry.title(UiLocale::EnUs), entry.title_en);
        assert_eq!(entry.subtitle(UiLocale::ZhCn), entry.subtitle_zh);
        assert_eq!(entry.subtitle(UiLocale::EnUs), entry.subtitle_en);

        for loc in UiLocale::ALL {
            assert_eq!(entry.badge(loc), entry.tab.label(loc));
            assert_eq!(
                validate_single_language_copy(loc, entry.title(loc)),
                Ok(()),
                "title failed single-language check for {} ({loc:?})",
                entry.card_id
            );
            assert_eq!(
                validate_single_language_copy(loc, entry.subtitle(loc)),
                Ok(()),
                "subtitle failed single-language check for {} ({loc:?})",
                entry.card_id
            );
        }
    }
}
