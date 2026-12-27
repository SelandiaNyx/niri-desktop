//! Widget tree inspection, copy auditing, container clearing, and semantic icon fallbacks.
//!
//! What this file owns:
//! - Recursive widget counting (`count_real_widgets`) and user-facing copy extraction
//!   (`collect_widget_copy_strings`, skipping `.nd-user-content` and GTK composite shadow nodes).
//! - Clean child-removal helpers (`clear_box_children`, `clear_listbox_rows`).
//! - Theme-aware symbolic icon lookup (`resolve_first_available_icon`, `perf_mode_icon_name`,
//!   `wallpaper_icon_name`, `notification_bell_icon_name`).
//!
//! What this file does NOT own: frame-clock unmap guards (`frame_clock.rs`) or anchoring/focus
//! helpers (`anchoring_and_focus.rs`).

use gtk4::prelude::*;

/// Recursively count live `gtk4::Widget` nodes inside `root` for `MonkeyAction::InspectTree`.
pub fn count_real_widgets(root: &impl IsA<gtk4::Widget>) -> u32 {
    fn walk(w: &gtk4::Widget) -> u32 {
        let mut total = 1u32;
        let mut child_opt = w.first_child();
        while let Some(child) = child_opt {
            total = total.saturating_add(walk(&child));
            child_opt = child.next_sibling();
        }
        total
    }
    walk(root.as_ref())
}

/// Walk every widget inside `root` and collect `(widget_path_context, user_facing_text)` pairs
/// across window titles, labels, buttons, entry/password placeholders, dropdown options, and tooltips.
pub fn collect_widget_copy_strings(root: &impl IsA<gtk4::Widget>) -> Vec<(String, String)> {
    fn push_non_empty(out: &mut Vec<(String, String)>, ctx: &str, text: &str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            out.push((ctx.to_string(), trimmed.to_string()));
        }
    }

    fn walk(w: &gtk4::Widget, path: &str, out: &mut Vec<(String, String)>) {
        // Dynamic user/hardware labels (e.g. peripheral names) carry `.nd-user-content` so raw
        // vendor product strings display verbatim without triggering static copy-locale audits.
        if w.has_css_class("nd-user-content") {
            return;
        }
        let cur_path = format!("{path}/{}", w.type_().name());

        if let Some(tip) = w.tooltip_text() {
            push_non_empty(out, &format!("{cur_path}[tooltip]"), tip.as_str());
        }

        if let Some(win) = w.downcast_ref::<gtk4::Window>()
            && let Some(title) = win.title()
        {
            push_non_empty(out, &format!("{cur_path}[window-title]"), title.as_str());
        }

        if let Some(lbl) = w.downcast_ref::<gtk4::Label>() {
            push_non_empty(out, &format!("{cur_path}[label]"), lbl.text().as_str());
        } else if let Some(entry) = w.downcast_ref::<gtk4::Entry>() {
            if let Some(ph) = entry.placeholder_text() {
                push_non_empty(out, &format!("{cur_path}[placeholder]"), ph.as_str());
            }
            return;
        } else if let Some(pw) = w.downcast_ref::<gtk4::PasswordEntry>() {
            if let Some(ph) = pw.placeholder_text() {
                push_non_empty(out, &format!("{cur_path}[pw-placeholder]"), ph.as_str());
            }
            // Skip GTK4 private composite shadow icons (`gtk40.mo` tooltips like CapsLock/Peek).
            return;
        }

        if let Some(dd) = w.downcast_ref::<gtk4::DropDown>() {
            if let Some(model) = dd.model()
                && let Some(str_list) = model.downcast_ref::<gtk4::StringList>()
            {
                for idx in 0..str_list.n_items() {
                    if let Some(item) = str_list.string(idx) {
                        push_non_empty(
                            out,
                            &format!("{cur_path}[dropdown-item-{idx}]"),
                            item.as_str(),
                        );
                    }
                }
            }
            // Skip GTK4 private composite `GtkDropDown` shadow search/empty (`gtk40.mo`) children.
            return;
        }

        if let Some(btn) = w.downcast_ref::<gtk4::Button>()
            && let Some(lbl) = btn.label()
        {
            push_non_empty(out, &format!("{cur_path}[button-label]"), lbl.as_str());
        }

        let mut child_opt = w.first_child();
        while let Some(child) = child_opt {
            walk(&child, &cur_path, out);
            child_opt = child.next_sibling();
        }
    }

    let mut out = Vec::new();
    walk(root.as_ref(), "", &mut out);
    out
}

/// Remove all children from a `gtk4::Box` cleanly.
pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Remove all children from a `gtk4::ListBox` cleanly.
pub fn clear_listbox_rows(listbox: &gtk4::ListBox) {
    while let Some(child) = listbox.first_child() {
        listbox.remove(&child);
    }
}

/// Return the first icon name present in the active display `gtk4::IconTheme`.
pub fn resolve_first_available_icon<'a>(candidates: &[&'a str]) -> &'a str {
    if let Some(display) = gtk4::is_initialized_main_thread()
        .then(gdk4::Display::default)
        .flatten()
    {
        let theme = gtk4::IconTheme::for_display(&display);
        for &name in candidates {
            if !name.is_empty() && theme.has_icon(name) {
                return name;
            }
        }
    }
    candidates
        .first()
        .copied()
        .unwrap_or("application-x-executable-symbolic")
}

/// Resolve distinct, crisp symbolic icons for each `PerfMode` verified against `breeze-dark`
/// (leaf / balanced speedometer gauge / rocket / gamepad) with Adwaita fallbacks so neither
/// `Spatial Rail` nor the bottom `Micro-OSD` ever displays `image-missing`.
pub fn perf_mode_icon_name(mode: niridesk_ipc::PerfMode) -> &'static str {
    let candidates: &[&str] = match mode {
        niridesk_ipc::PerfMode::Eco => &[
            "battery-profile-powersave-symbolic",
            "power-profile-power-saver-symbolic",
            "battery-good-symbolic",
        ],
        niridesk_ipc::PerfMode::Balanced => &[
            "battery-profile-balanced-symbolic",
            "power-profile-balanced-symbolic",
            "speedometer-symbolic",
        ],
        niridesk_ipc::PerfMode::Performance => &[
            "battery-profile-performance-symbolic",
            "power-profile-performance-symbolic",
            "speedometer-symbolic",
        ],
        niridesk_ipc::PerfMode::Gaming => &[
            "applications-games-symbolic",
            "input-gaming-symbolic",
            "applications-games",
        ],
    };
    resolve_first_available_icon(candidates)
}

/// Resolve a crisp symbolic wallpaper/picture icon present in both `breeze-dark` and `Adwaita`.
pub fn wallpaper_icon_name() -> &'static str {
    resolve_first_available_icon(&[
        "folder-pictures-symbolic",
        "view-preview-symbolic",
        "preferences-desktop-wallpaper",
        "preferences-desktop-wallpaper-symbolic",
        "image-x-generic-symbolic",
    ])
}

/// Resolve a crisp symbolic notification bell icon present in the active icon theme
/// (preferring `notifications-symbolic` for `breeze-dark`/`breeze`, falling back to
/// `preferences-system-notifications-symbolic` if absent).
pub fn notification_bell_icon_name(dnd_enabled: bool) -> &'static str {
    let candidates: &[&str] = if dnd_enabled {
        &[
            "notifications-disabled-symbolic",
            "notification-disabled-symbolic",
        ]
    } else {
        &[
            "notifications-symbolic",
            "notification-inactive-symbolic",
            "preferences-desktop-notification-symbolic",
            "preferences-system-notifications-symbolic",
        ]
    };
    resolve_first_available_icon(candidates)
}
