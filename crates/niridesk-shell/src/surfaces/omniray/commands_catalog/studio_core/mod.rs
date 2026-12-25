//! `StudioSettingEntry` schema and `Home` + Domains 1..=5 Omni-Ray deep-jump entries.
//!
//! # Responsibilities
//! - Declares the shared [`StudioSettingEntry`] descriptor schema and `const` locale accessors
//!   used across both `studio_core` and `studio_system`.
//! - Organizes static descriptors for `Home` and Domains 1..=5 into cohesive submodules:
//!   `home_and_appearance`, `wallpapers_and_display`, and `audio_and_network`.
//! - Concatenates all submodule slices at compile time into [`STUDIO_SETTINGS_CORE`] with zero
//!   heap allocation so `commands_catalog/mod.rs` keeps its exact `const` interface.
//!
//! # Boundaries & Fallbacks
//! - Does not define Domains 6..=10 or Wave E/T2/T3 entries (owned by `studio_system`).
//! - Does not perform runtime I/O, IPC, or unsafe operations.
//! - Preserves 100% existing `card_id`, `StudioTab`, icon, keyword, and pure single-language copy.

mod audio_and_network;
mod home_and_appearance;
mod wallpapers_and_display;

#[cfg(test)]
mod tests;

use niridesk_ipc::{StudioTab, UiLocale};

use audio_and_network::ENTRIES_AUDIO_AND_NETWORK;
use home_and_appearance::ENTRIES_HOME_AND_APPEARANCE;
use wallpapers_and_display::ENTRIES_WALLPAPERS_AND_DISPLAY;

#[derive(Debug, Clone, Copy)]
pub(crate) struct StudioSettingEntry {
    pub tab: StudioTab,
    pub card_id: &'static str,
    pub icon_name: &'static str,
    pub title_zh: &'static str,
    pub title_en: &'static str,
    pub subtitle_zh: &'static str,
    pub subtitle_en: &'static str,
    pub keywords: &'static str,
}

impl StudioSettingEntry {
    pub const fn title(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.title_zh,
            UiLocale::EnUs => self.title_en,
        }
    }

    pub const fn subtitle(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.subtitle_zh,
            UiLocale::EnUs => self.subtitle_en,
        }
    }

    pub const fn badge(&self, locale: UiLocale) -> &'static str {
        self.tab.label(locale)
    }
}

const CORE_SETTINGS_LEN: usize = ENTRIES_HOME_AND_APPEARANCE.len()
    + ENTRIES_WALLPAPERS_AND_DISPLAY.len()
    + ENTRIES_AUDIO_AND_NETWORK.len();

const fn build_studio_settings_core() -> [StudioSettingEntry; CORE_SETTINGS_LEN] {
    let mut out = [ENTRIES_HOME_AND_APPEARANCE[0]; CORE_SETTINGS_LEN];
    let mut cursor = 0;

    let mut i = 0;
    while i < ENTRIES_HOME_AND_APPEARANCE.len() {
        out[cursor] = ENTRIES_HOME_AND_APPEARANCE[i];
        cursor += 1;
        i += 1;
    }

    let mut j = 0;
    while j < ENTRIES_WALLPAPERS_AND_DISPLAY.len() {
        out[cursor] = ENTRIES_WALLPAPERS_AND_DISPLAY[j];
        cursor += 1;
        j += 1;
    }

    let mut k = 0;
    while k < ENTRIES_AUDIO_AND_NETWORK.len() {
        out[cursor] = ENTRIES_AUDIO_AND_NETWORK[k];
        cursor += 1;
        k += 1;
    }

    out
}

const STUDIO_SETTINGS_CORE_ARRAY: [StudioSettingEntry; CORE_SETTINGS_LEN] =
    build_studio_settings_core();

/// `Home` + Domains 1..=5 Studio setting entries (concatenated at compile time in `mod.rs`).
pub(super) const STUDIO_SETTINGS_CORE: &[StudioSettingEntry] = &STUDIO_SETTINGS_CORE_ARRAY;
