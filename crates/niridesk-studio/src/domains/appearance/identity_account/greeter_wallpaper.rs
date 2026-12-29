//! The account card exposes a separate login fallback review. Merely
//! displaying this row checks status. A person must choose and confirm
//! the exact public picture before any request reaches Polkit.

use gtk4::prelude::*;
use std::path::Path;
mod source;
#[cfg(test)]
mod tests;
mod view;
mod wiring;

pub(in crate::domains::appearance) use source::resolve_active_greeter_wallpaper_image;
pub(super) use wiring::wire_greeter_wallpaper_sync;

pub(super) struct Widgets {
    pub(super) pane: gtk4::Box,
    pub(super) badge: gtk4::Label,
    pub(super) status: gtk4::Label,
    pub(super) sync: gtk4::Button,
    pub(super) pick: gtk4::Button,
    pub(super) undo: gtk4::Button,
    pub(super) refresh: gtk4::Button,
}

pub(super) fn format_shell_display_label(shell_path: &str) -> String {
    let base = Path::new(shell_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(shell_path);
    match base {
        "fish" => format!("Fish ({shell_path})"),
        "bash" => format!("Bash ({shell_path})"),
        "zsh" => format!("Zsh ({shell_path})"),
        _ => shell_path.to_string(),
    }
}

pub(super) fn clear_box_children_flow(flow: &gtk4::FlowBox) {
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }
}
