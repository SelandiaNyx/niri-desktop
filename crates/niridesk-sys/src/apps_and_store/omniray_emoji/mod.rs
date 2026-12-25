//! Compact static bilingual (`zh_CN` + `en_US`) emoji, symbol, arrow, math/UI glyph, and
//! kaomoji catalog for Omni-Ray's `:` power mode.
//!
//! - **What this module owns**: [`EmojiCategory`], [`EmojiEntry`], [`EMOJI_TABLE`] (`&'static`
//!   contiguous array living strictly in `.rodata` shared pages with ~0 MiB heap overhead), and
//!   [`search_emojis`].
//! - **Submodule layout**:
//!   - `catalog_faces`: Smileys, hands/gestures, and hearts/reactions (154 entries).
//!   - `catalog_world`: Nature/weather/animals/food and objects/tech/dev/media (100 entries).
//!   - `catalog_symbols`: Arrows, symbols/status, math/UI glyphs, and kaomoji (128 entries).
//!   - `search`: Deterministic bilingual token scoring and bounded result collection.
//! - **Explicitly does NOT own**: Clipboard publishing, snippet templates (`omniray_snippets.rs`),
//!   or GTK4 rendering (`niridesk-shell`).
//! - **Memory & safety invariants**: Zero heap allocation for the catalog itself, zero `unsafe`,
//!   zero I/O, zero external crates, and deterministic tie-breaking by table index.

mod catalog_faces;
mod catalog_symbols;
mod catalog_world;
mod search;
#[cfg(test)]
mod tests;

pub use search::search_emojis;

/// Logical category grouping for Omni-Ray's `:` picker badges and keyword matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmojiCategory {
    Smileys,
    Hands,
    Hearts,
    Nature,
    Objects,
    Arrows,
    Symbols,
    MathUi,
    Kaomoji,
}

impl EmojiCategory {
    /// Pure Simplified Chinese category label.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Smileys => "表情",
            Self::Hands => "手势",
            Self::Hearts => "爱心",
            Self::Nature => "自然",
            Self::Objects => "物品",
            Self::Arrows => "箭头",
            Self::Symbols => "符号",
            Self::MathUi => "数学与界面",
            Self::Kaomoji => "颜文字",
        }
    }

    /// Pure English category label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Smileys => "Smileys",
            Self::Hands => "Gestures",
            Self::Hearts => "Hearts",
            Self::Nature => "Nature",
            Self::Objects => "Objects",
            Self::Arrows => "Arrows",
            Self::Symbols => "Symbols",
            Self::MathUi => "Math & UI",
            Self::Kaomoji => "Kaomoji",
        }
    }

    /// Bilingual search keyword token for this category.
    pub(super) const fn search_hint(self) -> &'static str {
        match self {
            Self::Smileys => "emoji face smile 表情 笑脸",
            Self::Hands => "hand gesture people 手势 人物",
            Self::Hearts => "heart love emotion 爱心 喜欢",
            Self::Nature => "nature animal weather food 自然 动物 天气 食物",
            Self::Objects => "object tech dev work 物品 科技 开发",
            Self::Arrows => "arrow direction 箭头 方向",
            Self::Symbols => "symbol status mark 符号 状态 标记",
            Self::MathUi => "math box ui glyph 数学 界面 框线",
            Self::Kaomoji => "kaomoji emoticon 颜文字 卖萌",
        }
    }
}

/// Static `.rodata` descriptor for one copyable emoji, glyph, or kaomoji entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmojiEntry {
    pub glyph: &'static str,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub category: EmojiCategory,
    pub keywords: &'static str,
}

/// Compact `const` constructor shared by the catalog slice submodules.
pub(super) const fn e(
    glyph: &'static str,
    name_zh: &'static str,
    name_en: &'static str,
    category: EmojiCategory,
    keywords: &'static str,
) -> EmojiEntry {
    EmojiEntry {
        glyph,
        name_zh,
        name_en,
        category,
        keywords,
    }
}

const TOTAL_ENTRIES: usize =
    catalog_faces::ENTRIES.len() + catalog_world::ENTRIES.len() + catalog_symbols::ENTRIES.len();
const EMPTY_ENTRY: EmojiEntry = e("", "", "", EmojiCategory::Symbols, "");

/// Flatten the partitioned catalog arrays into one contiguous `.rodata` array at compile time
/// so `EMOJI_TABLE` preserves exact index ordering (tie-break invariant) with zero heap cost.
const fn build_table() -> [EmojiEntry; TOTAL_ENTRIES] {
    let mut out = [EMPTY_ENTRY; TOTAL_ENTRIES];
    let chunks: [&[EmojiEntry]; 3] = [
        &catalog_faces::ENTRIES,
        &catalog_world::ENTRIES,
        &catalog_symbols::ENTRIES,
    ];
    let (mut cursor, mut c) = (0, 0);
    while c < chunks.len() {
        let mut i = 0;
        while i < chunks[c].len() {
            out[cursor] = chunks[c][i];
            cursor += 1;
            i += 1;
        }
        c += 1;
    }
    out
}

static EMOJI_TABLE_DATA: [EmojiEntry; TOTAL_ENTRIES] = build_table();

/// Curated static table (370+ high-frequency emojis, arrows, math/UI glyphs, and kaomoji).
pub static EMOJI_TABLE: &[EmojiEntry] = &EMOJI_TABLE_DATA;
