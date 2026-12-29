//! Preserve the app tile grid. A resource chooser, status and three local
//! actions share the existing card. Keep paths out of minimum width and
//! never infer an applied theme from a binary or a file's mere presence.

use super::copy;
use crate::domains::{
    BadgeKind, append_tile_to_grid, build_section_card, build_tile_grid, configure_ellipsize,
    set_badge_state, set_pointer,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::theme_publication::{App, Issue, TARGETS, Target};

type Chip = (&'static str, gtk4::Button, gtk4::Label);

pub(super) struct Widgets {
    pub chips: Vec<Chip>,
    pub grid: gtk4::FlowBox,
    pub files: gtk4::DropDown,
    pub path: gtk4::Label,
    pub help: gtk4::Label,
    pub status: gtk4::Label,
    pub receipt: gtk4::Label,
    pub apply: gtk4::Button,
    pub undo: gtk4::Button,
    pub stop: gtk4::Button,
    pub refresh: gtk4::Button,
}

fn caption() -> gtk4::Label {
    let label = gtk4::Label::builder()
        .xalign(0.)
        .wrap(true)
        .width_chars(1)
        .hexpand(true)
        .build();
    label.add_css_class("nd-caption");
    label
}

fn action(label: &str, primary: bool) -> gtk4::Button {
    let button = gtk4::Button::with_label(label);
    button.add_css_class(if primary {
        "nd-action-primary"
    } else {
        "nd-action-secondary"
    });
    set_pointer(&button);
    button
}

impl Widgets {
    pub fn build(loc: UiLocale) -> (gtk4::Box, Self) {
        let (card, header, body) = build_section_card(
            tr(loc, "应用主题同步", "Theme Sync"),
            Some(tr(
                loc,
                "选择应用和文件，先查看更改，再决定是否跟随桌面。只有已选的文件会自动更新。",
                "Choose an app and file to review. Only files you choose to follow will update automatically.",
            )),
        );
        let refresh = action(tr(loc, "刷新", "Refresh"), false);
        header.append(&refresh);
        let grid = build_tile_grid(5);
        grid.set_min_children_per_line(2);
        let mut chips: Vec<Chip> = Vec::new();
        for target in TARGETS {
            let name = copy::group(target.app());
            if chips.iter().any(|(existing, _, _)| *existing == name) {
                continue;
            }
            let tile = gtk4::Button::new();
            tile.add_css_class("nd-tile");
            set_pointer(&tile);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let application = gtk4::Label::new(Some(name));
            application.add_css_class("nd-row-title");
            application.add_css_class("nd-user-content");
            application.set_xalign(0.);
            application.set_hexpand(true);
            application.set_width_chars(1);
            configure_ellipsize(&application, 12);
            row.append(&application);
            let badge = gtk4::Label::new(None);
            badge.add_css_class("nd-badge");
            badge.set_visible(false);
            row.append(&badge);
            tile.set_child(Some(&row));
            append_tile_to_grid(&grid, &tile, 140);
            chips.push((name, tile, badge));
        }
        body.append(&grid);
        let files = gtk4::DropDown::from_strings(&[]);
        files.update_property(&[gtk4::accessible::Property::Label(tr(
            loc,
            "选择应用主题文件",
            "Select an app theme file",
        ))]);
        files.set_hexpand(true);
        set_pointer(&files);
        body.append(&files);
        let path = caption();
        path.set_wrap_mode(gtk4::pango::WrapMode::Char);
        path.add_css_class("nd-user-content");
        path.set_selectable(true);
        let help = caption();
        let status = caption();
        let receipt = caption();
        receipt.set_visible(false);
        for label in [&path, &help, &status, &receipt] {
            body.append(label);
        }
        let apply = action(tr(loc, "查看更改", "Review"), true);
        let undo = action(tr(loc, "撤销", "Undo"), false);
        let stop = action(tr(loc, "停止跟随", "Stop Following"), false);
        let buttons = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .homogeneous(true)
            .build();
        for button in [&apply, &undo, &stop] {
            button.set_sensitive(false);
            buttons.append(button);
        }
        body.append(&buttons);
        (
            card,
            Self {
                chips,
                grid,
                files,
                path,
                help,
                status,
                receipt,
                apply,
                undo,
                stop,
                refresh,
            },
        )
    }

    pub fn select(&self, group: &str, loc: UiLocale) -> Vec<Target> {
        for (name, tile, _) in &self.chips {
            crate::domains::set_pill_active(tile, *name == group);
        }
        let targets: Vec<_> = TARGETS
            .iter()
            .copied()
            .filter(|t| copy::group(t.app()) == group)
            .collect();
        let labels = targets
            .iter()
            .map(|&t| copy::label(t, loc))
            .collect::<Vec<_>>();
        self.files.set_model(Some(&gtk4::StringList::new(&labels)));
        self.files.set_selected(0);
        targets
    }

    /// Count the same files users see in this group's selector. A partial
    /// failure must not hide the other choices or imply a successful write.
    pub fn show_probes(&self, items: Vec<(App, Result<bool, Issue>)>, loc: UiLocale) {
        for (name, _, badge) in &self.chips {
            let mut total = 0;
            let mut enabled = 0;
            let mut paused = 0;
            for (app, result) in &items {
                if copy::group(*app) == *name {
                    total += 1;
                    match result {
                        Ok(true) => enabled += 1,
                        Ok(false) => (),
                        Err(_) => paused += 1,
                    }
                }
            }
            let (kind, text) = if total == 0 {
                (BadgeKind::Neutral, tr(loc, "未知", "Unknown").to_owned())
            } else if paused > 0 {
                (BadgeKind::Warn, tr(loc, "需核对", "Review").to_owned())
            } else if enabled > 0 {
                (
                    BadgeKind::Accent,
                    format!("{} {enabled}/{total}", tr(loc, "跟随", "Auto")),
                )
            } else {
                (BadgeKind::Neutral, tr(loc, "手动", "Manual").to_owned())
            };
            badge.set_visible(true);
            set_badge_state(badge, kind, &text);
            let detail = if loc.is_zh() {
                format!("共 {total} 个文件，跟随 {enabled} 个，需核对 {paused} 个。")
            } else {
                format!("{total} files, {enabled} following, {paused} to review.")
            };
            badge.set_tooltip_text((total != 0).then_some(detail.as_str()));
        }
    }
    pub fn show_receipt(&self, text: &str) {
        self.receipt.set_text(text);
        self.receipt.set_visible(!text.is_empty());
    }
}
