//! Static forbidden meta-phrase tables and strict Latin proper-noun allowlist for `zh_CN` copy.
//!
//! Thin facade consumed exclusively by [`super::validator`]. Re-exports [`FORBIDDEN_META_CJK`]
//! and [`FORBIDDEN_META_ASCII_LOWER`], and concatenates four domain-owned proper-noun slices
//! at compile time into [`ALLOWED_ZH_LATIN_PROPER_NOUNS`]:
//! - [`desktop_stack`]: network, audio/bus, compositor, toolkit, and input-method nouns.
//! - [`ecosystem_tools`]: terminal, editor, package, security, and gaming ecosystem tools.
//! - [`hardware_formats`]: display/storage/silicon hardware, color/file formats, AI, and brand nouns.
//! - [`system_keycaps`]: Arch/Linux kernel/driver/portal nouns, units, and keyboard keycaps.
//!
//! Does NOT contain runtime validation logic (`validator`) or locale selection helpers (`locale`).

mod desktop_stack;
mod ecosystem_tools;
mod hardware_formats;
mod system_keycaps;

#[cfg(test)]
mod tests;

use self::desktop_stack::DESKTOP_STACK_PROPER_NOUNS;
use self::ecosystem_tools::ECOSYSTEM_TOOL_PROPER_NOUNS;
use self::hardware_formats::HARDWARE_FORMAT_BRAND_PROPER_NOUNS;
use self::system_keycaps::SYSTEM_KEYCAP_PROPER_NOUNS;

pub(super) const FORBIDDEN_META_CJK: &[&str] = &["取代", "旧面板", "非单纯换色", "零子进程", "旧版"];

pub(super) const FORBIDDEN_META_ASCII_LOWER: &[&str] = &[
    "ext-session-lock",
    "domain 01",
    "domain 02",
    "domain 03",
    "domain 04",
    "domain 05",
    "domain 06",
    "domain 07",
    "domain 08",
    "domain 09",
    "domain 10",
    "01 blueprint",
];

// Preserves the exact concatenation order of the original monolithic allowlist table.
const ALLOWED_GROUPS: &[&[&str]] = &[
    DESKTOP_STACK_PROPER_NOUNS,
    ECOSYSTEM_TOOL_PROPER_NOUNS,
    HARDWARE_FORMAT_BRAND_PROPER_NOUNS,
    SYSTEM_KEYCAP_PROPER_NOUNS,
];

const ALLOWED_COUNT: usize = {
    let mut total = 0;
    let mut g = 0;
    while g < ALLOWED_GROUPS.len() {
        total += ALLOWED_GROUPS[g].len();
        g += 1;
    }
    total
};

// Const-flatten domain slices into one contiguous `&[&str]` so `super::validator` keeps its
// exact single-slice API with zero duplicated entries and zero runtime allocation.
const ALLOWED_ZH_LATIN_PROPER_NOUNS_BUF: [&str; ALLOWED_COUNT] = {
    let mut buf = [""; ALLOWED_COUNT];
    let mut out = 0;
    let mut g = 0;
    while g < ALLOWED_GROUPS.len() {
        let group = ALLOWED_GROUPS[g];
        let mut i = 0;
        while i < group.len() {
            buf[out] = group[i];
            out += 1;
            i += 1;
        }
        g += 1;
    }
    buf
};

/// Strict allowlist of genuine technical acronyms, hardware/software proper nouns, and keyboard
/// keycap names permitted in Latin script inside `zh_CN` UI copy.
pub(super) const ALLOWED_ZH_LATIN_PROPER_NOUNS: &[&str] = &ALLOWED_ZH_LATIN_PROPER_NOUNS_BUF;
