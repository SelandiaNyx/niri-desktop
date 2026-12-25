//! Card `"notif-history"` (async SQLite notification history viewer + live test notification
//! dispatcher) for `notifications_keybinds::notif_rules`.
//!
//! - **Owns**:
//!   - `build_notification_history_and_test_card` entry point preserving parent API parity.
//!   - `sanitize.rs`: Whitespace-first bounded Bidi/control sanitizer, row display resolution,
//!     query filter, error formatter, and urgency dropdown mapping.
//!   - `history_view.rs`: Scrolled notification history list renderer and async SQLite loader.
//!   - `test_form.rs`: Collapsed live test notification disclosure and D-Bus dispatch wiring.
//!   - `tests.rs`: Unit tests for sanitization, `.nd-user-content` flags, filtering, and copy.
//! - **Explicitly does NOT touch**: Notification filter rules (`rules_card.rs`, `rules_list/`),
//!   SQLite schema or write paths, or `niridesk-shell` toast rendering.
//! - **Safety & lifecycle boundaries**: Every GTK callback and async completion captures
//!   `glib::WeakRef` handles so `Entry <-> Button` and in-flight D-Bus/SQLite tasks cannot form
//!   strong widget reference cycles or retain destroyed widgets. SQLite reads stay off the GTK
//!   main thread via `tokio::task::spawn_blocking`.

mod history_view;
mod sanitize;
#[cfg(test)]
mod tests;
mod test_form;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use self::history_view::{build_history_viewer, wire_history_loader};
use self::test_form::build_test_notification_section;
use super::helpers::format_history_count_badge;
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::StudioRuntime;

/// Build Card `"notif-history"` (Recent SQLite Notification History & Live Test Notification
/// Trigger) for Sub-Tab 1 (`"notifications"`).
pub(in crate::domains::notifications_keybinds) fn build_notification_history_and_test_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<dyn Fn()>) {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, hdr, body) = build_section_card(
        tr(
            loc,
            "最近通知历史与测试触发器",
            "Recent Notification History & Rule Tester",
        ),
        Some(tr(
            loc,
            "从本地 SQLite 数据库读取最近通知历史，并可即时发送测试桌面通知以验证上方规则匹配效果。",
            "Browse recent desktop notifications from local SQLite storage and send a live test notification to verify your filter rules.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(&format_history_count_badge(0, loc)));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    hdr.append(&count_badge);

    let btn_refresh = make_pill_button(tr(loc, "刷新历史", "Refresh History"), false);
    hdr.append(&btn_refresh);

    let viewer = build_history_viewer(loc);
    let (render_history_fn, reload_history_fn) =
        wire_history_loader(runtime, coord, &count_badge, &viewer, loc);

    // Live Test Notification Disclosure (collapsed by default so history sits above the fold).
    let test_disc = build_test_notification_section(
        runtime,
        coord,
        ro_tip,
        Rc::clone(&reload_history_fn),
        loc,
    );
    body.append(&test_disc);
    body.append(&viewer.search_entry);
    body.append(&viewer.scroll);

    // Initial async load (never blocks UI startup).
    reload_history_fn();

    {
        let rf = Rc::clone(&reload_history_fn);
        btn_refresh.connect_clicked(move |_| rf());
    }
    {
        let render_s = Rc::clone(&render_history_fn);
        viewer
            .search_entry
            .connect_search_changed(move |_| render_s());
    }

    (card, reload_history_fn)
}
