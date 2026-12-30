//! Unit tests for `search_jump` (catalog coverage, invariants, fuzzy ranking, fairness, and
//! edge-case query handling).
//!
//! - **Owns**: Shared test fixture builders and submodule declarations:
//!   - `catalog_and_resolve`: catalog coverage, copy purity, uniqueness invariants, and keybinds.
//!   - `scroll_and_edges`: ranking tiers, CJK/ASCII fairness, case folding, and hostile queries.

use std::path::PathBuf;

use niridesk_ipc::StudioTab;
use niridesk_sys::NiriKeybind;

use super::{JumpAction, JumpItem};

mod catalog_and_resolve;
mod intents;
mod scroll_and_edges;

fn make_jump_item(
    title_zh: &str,
    title_en: &str,
    tab: StudioTab,
    action: JumpAction,
) -> JumpItem {
    JumpItem {
        title_zh: title_zh.to_string(),
        title_en: title_en.to_string(),
        subtitle_zh: "子标题".to_string(),
        subtitle_en: "sub".to_string(),
        badge_zh: "徽章".to_string(),
        badge_en: "badge".to_string(),
        keywords: String::new(),
        tab,
        action,
    }
}

fn with_meta(
    mut item: JumpItem,
    sub_zh: &str,
    sub_en: &str,
    badge_zh: &str,
    badge_en: &str,
    kw: &str,
) -> JumpItem {
    item.subtitle_zh = sub_zh.to_string();
    item.subtitle_en = sub_en.to_string();
    item.badge_zh = badge_zh.to_string();
    item.badge_en = badge_en.to_string();
    item.keywords = kw.to_string();
    item
}

fn make_keybind(chord: &str, category: &str, action: &str, title: Option<&str>) -> NiriKeybind {
    NiriKeybind {
        chord: chord.to_string(),
        title: title.map(str::to_string),
        action: action.to_string(),
        category: category.to_string(),
        allow_when_locked: false,
        repeat: None,
        cooldown_ms: None,
        source_file: PathBuf::from("niri/conf/binds/test.kdl"),
        line: 1,
    }
}
