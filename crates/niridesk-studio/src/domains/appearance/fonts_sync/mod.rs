//! Domain 1 Appearance submodule: System Fonts, Icons, Cursor Theme & Cross-Ecosystem Theme Sync.
//!
//! - **What this module owns**:
//!   - `fonts_card` / `fonts_actions`: Card `"appearance-fonts-themes"` (Fontconfig UI/monospace
//!     fonts, XDG icon themes, XCursor theme/size, live Pango specimen preview, async apply).
//!   - `ecosystem_card`: Card `"appearance-ecosystem"` (9-app cross-ecosystem atomic theme sync).
//!   - `helpers`: Shared dropdown builders, Pango preview helper, and [`FontsCardRefs`](helpers::FontsCardRefs).
//! - **Explicitly does NOT own**: Theme presets/remix, shell rail layout, or terminal studio cards.

mod ecosystem_card;
mod fonts_actions;
mod fonts_card;
mod helpers;

pub(super) use ecosystem_card::build_ecosystem_sync_card;
pub(super) use fonts_card::build_fonts_themes_card;
