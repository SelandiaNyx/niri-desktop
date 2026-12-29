//! Display brightness and warm color temperature on "display-luminance".
//! Keep the hardware controls independent of the night light preference.
//! No device discovery in read-only previews, no GTK-thread file or bus I/O.

mod brightness;
mod helpers;
mod night;
#[cfg(test)]
mod tests;

use crate::domains::{DomainCoordinator, build_section_card};
use crate::runtime::{StudioInitialData, StudioRuntime};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::cell::RefCell;
use std::rc::Rc;

const DEBOUNCE_MS: u64 = 150;

/// Cancel a pending GLib timer, dropping `RefMut` before calling `SourceId::remove()`.
fn cancel_timer_slot(slot: &Rc<RefCell<Option<glib::SourceId>>>) {
    let sid = slot.borrow_mut().take();
    if let Some(sid) = sid {
        sid.remove();
    }
}

/// Build Card `"display-luminance"` for Sub-Tab 2 (`"lighting"`, `亮度与护眼`).
pub(super) fn build_lighting_color_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (lum_card, lum_actions, lum_body) = build_section_card(
        tr(loc, "屏幕亮度与护眼夜灯", "Screen Brightness & Night Light"),
        Some(tr(
            loc,
            "逐屏调节亮度。外接屏幕需要先读取，快捷键选择仅在本次桌面会话有效。",
            "Read external displays before adjusting. The shortcut target lasts for this desktop session.",
        )),
    );

    brightness::attach(runtime, coord, loc, &lum_actions, &lum_body);
    night::attach(runtime, initial, coord, loc, &lum_body);
    lum_card
}
