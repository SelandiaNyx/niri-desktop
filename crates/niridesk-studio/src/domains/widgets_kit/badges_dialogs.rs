//! Status pill badge state transitions and `libadwaita::AlertDialog` confirmation helpers.
//!
//! Responsibilities:
//! - Define `BadgeKind` and atomically swap sibling `nd-badge-*` CSS classes via `set_badge_state`.
//! - Present non-destructive (`confirm_action`) and destructive (`confirm_destructive`)
//!   confirmation dialogs using `libadwaita::AlertDialog` (`v1_5` ABI) with safe cancel defaults.
//!
//! Does NOT own icon resolution, layout containers, or domain state mutations.
//! Safety & lifecycle invariants:
//! - `present_confirm_dialog` moves `on_confirm` directly into `AlertDialog::choose`'s `FnOnce`
//!   callback so it executes at most once with no `RefCell` borrow and never captures `parent`.
//! - Zero `.unwrap()` / `.expect()` calls and zero `unsafe` blocks.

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

pub(super) const BADGE_VARIANT_CLASSES: [&str; 4] = [
    "nd-badge-accent",
    "nd-badge-ok",
    "nd-badge-warn",
    "nd-badge-err",
];

pub(super) fn badge_css_class(kind: BadgeKind) -> Option<&'static str> {
    match kind {
        BadgeKind::Neutral => None,
        BadgeKind::Accent => Some("nd-badge-accent"),
        BadgeKind::Ok => Some("nd-badge-ok"),
        BadgeKind::Warn => Some("nd-badge-warn"),
        BadgeKind::Err => Some("nd-badge-err"),
    }
}

pub(super) fn confirm_cancel_label(heading: &str, accept_label: &str) -> &'static str {
    if niridesk_design::contains_cjk(accept_label) || niridesk_design::contains_cjk(heading) {
        "取消"
    } else {
        "Cancel"
    }
}

/// Atomically replace sibling `nd-badge-*` semantic classes and update badge text.
pub fn set_badge_state(lbl: &gtk4::Label, kind: BadgeKind, text: &str) {
    for cls in BADGE_VARIANT_CLASSES {
        lbl.remove_css_class(cls);
    }
    lbl.add_css_class("nd-badge");
    if let Some(cls) = badge_css_class(kind) {
        lbl.add_css_class(cls);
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
    let cancel_label = confirm_cancel_label(heading, accept_label);
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", cancel_label);
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", appearance);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    // Move `on_confirm` straight into `AlertDialog::choose`'s `FnOnce` closure so it runs at
    // most once without holding a `RefMut` across the callback or retaining `parent`.
    let win_parent = parent.and_then(|w| w.root().and_then(|r| r.downcast::<gtk4::Window>().ok()));
    dialog.choose(
        win_parent.as_ref(),
        gtk4::gio::Cancellable::NONE,
        move |resp| {
            if resp == "confirm" {
                on_confirm();
            }
        },
    );
}
