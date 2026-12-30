//! The header disconnect button is a shortcut only for an unambiguous,
//! complete observation. Never choose an adapter by order, signal or SSID.
//! Multiple active adapters remain independently selectable in their rows.

use super::{Catalog, Hotspot, Issue, UiLocale, issue, tr};
use gtk4::prelude::*;

pub(super) fn unique<T>(
    incomplete: bool,
    mut active: impl Iterator<Item = T>,
) -> Result<Option<T>, Issue> {
    if incomplete {
        return Err(Issue::Incomplete);
    }
    let first = active.next();
    if active.next().is_some() {
        Err(Issue::DeviceSelection)
    } else {
        Ok(first)
    }
}

pub(super) fn target(data: &Catalog) -> Result<Option<&Hotspot>, Issue> {
    let selected = unique(
        data.incomplete,
        data.hotspots.iter().filter(|row| row.summary().active),
    )?;
    if let Some(reason) = selected.and_then(Hotspot::restriction) {
        return Err(reason);
    }
    Ok(selected)
}

pub(super) fn disconnect_button(
    button: &gtk4::Button,
    available: Result<bool, Issue>,
    loc: UiLocale,
) {
    button.set_sensitive(available == Ok(true));
    button.set_tooltip_text(Some(match available {
        Ok(true) => tr(
            loc,
            "审阅断开当前无线连接",
            "Review disconnecting the active Wi-Fi connection",
        ),
        Ok(false) => tr(loc, "没有活动的无线连接", "No active Wi-Fi connection"),
        Err(Issue::DeviceSelection) => tr(
            loc,
            "多张网卡已连接。请在下方选择要断开的连接。",
            "Multiple adapters are connected. Choose the connection to disconnect below.",
        ),
        Err(reason) => issue(loc, reason),
    }));
}
