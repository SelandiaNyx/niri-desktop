//! Asset enumeration only. A font or icon being first in the installed
//! catalog does not make it active. The shared appearance editor supplies
//! local choices. The external settings backend is inspected on request.

use super::{DesktopAppearanceSnapshot, discover_icon_and_cursor_themes, probe_font_catalog};

pub async fn probe_desktop_appearance_snapshot() -> DesktopAppearanceSnapshot {
    let (fonts, themes) = tokio::join!(
        probe_font_catalog(),
        tokio::task::spawn_blocking(discover_icon_and_cursor_themes)
    );
    let (icon_themes, cursor_themes) = themes.unwrap_or_default();
    DesktopAppearanceSnapshot {
        fonts,
        icon_themes,
        cursor_themes,
    }
}
