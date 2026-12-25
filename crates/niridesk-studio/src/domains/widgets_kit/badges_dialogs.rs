//! Status pill badge state transitions and `libadwaita::AlertDialog` confirmation helpers.
//!
//! Responsibilities:
//! - Define `BadgeKind` and atomically swap sibling `nd-badge-*` CSS classes via `set_badge_state`.
//! - Present non-destructive (`confirm_action`) and destructive (`confirm_destructive`)
//!   confirmation dialogs using `libadwaita::AlertDialog` (`v1_5` ABI) with safe cancel defaults.
//!
//! Does NOT own icon resolution, layout containers, or domain state mutations.
//! Safety & lifecycle invariants:
//! - `present_confirm_dialog` stores `on_confirm` in `RefCell<Option<_>>` so it executes at most
//!   once and never captures a strong reference to `parent` (avoiding GTK reference cycles).
//! - Zero `.unwrap()` / `.expect()` calls and zero `unsafe` blocks.

use std::cell::RefCell;

use gtk4::prelude::*;
use libadwaita::prelude::*;

/// Visual tone for domain status pill badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeKind {
    Neutral,
    Accent,
    Ok,
    Warn,
    Err,
}

/// Atomically replace sibling `nd-badge-*` semantic classes and update badge text.
pub fn set_badge_state(lbl: &gtk4::Label, kind: BadgeKind, text: &str) {
    for cls in [
        "nd-badge-accent",
        "nd-badge-ok",
        "nd-badge-warn",
        "nd-badge-err",
    ] {
        lbl.remove_css_class(cls);
    }
    lbl.add_css_class("nd-badge");
    match kind {
        BadgeKind::Neutral => {}
        BadgeKind::Accent => lbl.add_css_class("nd-badge-accent"),
        BadgeKind::Ok => lbl.add_css_class("nd-badge-ok"),
        BadgeKind::Warn => lbl.add_css_class("nd-badge-warn"),
        BadgeKind::Err => lbl.add_css_class("nd-badge-err"),
    }
    lbl.set_text(text);
}

/// Present a positive/non-destructive confirmation dialog (`ResponseAppearance::Suggested`)
/// using `libadwaita::AlertDialog` — reserved for safe optimizations and hardware rule installs,
/// keeping red destructive buttons strictly for deletions or risky resets.
pub fn confirm_action(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    present_confirm_dialog(
        parent,
        heading,
        body,
        accept_label,
        libadwaita::ResponseAppearance::Suggested,
        on_confirm,
    );
}

/// Present a destructive confirmation dialog using `libadwaita::AlertDialog`.
pub fn confirm_destructive(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    present_confirm_dialog(
        parent,
        heading,
        body,
        accept_label,
        libadwaita::ResponseAppearance::Destructive,
        on_confirm,
    );
}

fn present_confirm_dialog(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    appearance: libadwaita::ResponseAppearance,
    on_confirm: impl FnOnce() + 'static,
) {
    let cancel_label = if niridesk_design::contains_cjk(accept_label)
        || niridesk_design::contains_cjk(heading)
    {
        "取消"
    } else {
        "Cancel"
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", cancel_label);
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", appearance);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    // Take-once slot keeps `on_confirm` single-shot without retaining `parent` in the callback.
    let confirm_cb = RefCell::new(Some(on_confirm));
    let win_parent = parent.and_then(|w| w.root().and_then(|r| r.downcast::<gtk4::Window>().ok()));
    dialog.choose(
        win_parent.as_ref(),
        gtk4::gio::Cancellable::NONE,
        move |resp| {
            if resp == "confirm"
                && let Some(cb) = confirm_cb.borrow_mut().take()
            {
                cb();
            }
        },
    );
}
