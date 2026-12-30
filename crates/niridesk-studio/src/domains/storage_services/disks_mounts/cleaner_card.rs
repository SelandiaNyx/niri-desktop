//! “storage-cleaner” owns two independent on-demand reviews. Only a live,
//! explicitly confirmed row can consume its manifest. Never inspect caches
//! while hydrating, refreshing a tab or rendering a gallery.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CleanupIssue, CleanupReview, SafeCacheTarget as Target};

use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_section_card, build_tile_grid, set_pointer,
};
use crate::runtime::StudioRuntime;

mod copy;
mod dialog;
#[cfg(test)]
mod mapped_tests;
#[cfg(test)]
pub(super) use copy::format_cache_stat;
use copy::{feedback, issue, overview};

pub(in crate::domains::storage_services) fn build_cleaner_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "缓存与回收站清理", "Cache & Trash Cleaner"),
        Some(tr(
            loc,
            "分别检查个人目录，确认后只删除核对通过的项目。链接、其他挂载和无法识别的内容会保留。",
            "Review one folder at a time. Links, other mounts and unrecognized items are left alone.",
        )),
    );
    let badge = gtk4::Label::new(Some(tr(loc, "按需检查", "On demand")));
    badge.add_css_class("nd-badge");
    actions.append(&badge);
    let grid = build_tile_grid(2);
    for target in [Target::Thumbnails, Target::Trash] {
        append_tile_to_grid(&grid, &row(runtime, coord, target, loc), 0);
    }
    body.append(&grid);
    card
}

fn row(rt: &StudioRuntime, coord: &DomainCoordinator, target: Target, loc: UiLocale) -> gtk4::Box {
    let tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    tile.add_css_class("nd-tile");
    let text = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    text.set_hexpand(true);
    let (name, hint) = match target {
        Target::Thumbnails => (
            tr(loc, "缩略图缓存", "Thumbnail cache"),
            tr(
                loc,
                "只检查标准尺寸和失败记录。",
                "Checks standard sizes and failed previews.",
            ),
        ),
        Target::Trash => (
            tr(loc, "个人回收站", "Home trash"),
            tr(
                loc,
                "仅处理带有恢复信息的项目。",
                "Requires a matching restore record.",
            ),
        ),
    };
    let title = gtk4::Label::new(Some(name));
    title.add_css_class("nd-row-title");
    let note = gtk4::Label::new(Some(hint));
    note.add_css_class("nd-caption");
    for label in [&title, &note] {
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(pango::WrapMode::WordChar);
        label.set_max_width_chars(26);
        text.append(label);
    }
    tile.append(&text);
    let button = gtk4::Button::with_label(tr(loc, "检查", "Review"));
    button.set_valign(gtk4::Align::Center);
    button.add_css_class("pill");
    button.set_tooltip_text(Some(name));
    set_pointer(&button);
    tile.append(&button);
    if rt.read_only_mode {
        button.set_sensitive(false);
        note.set_label(tr(loc, "只读预览", "Read-only preview"));
        return tile;
    }
    let page = Rc::new(Cell::new(0u64));
    let run = Row {
        button: button.downgrade(),
        note: note.downgrade(),
        page: page.clone(),
        rt: rt.clone(),
        coord: coord.clone(),
        generation: coord.generation(),
        loc,
        target,
    };
    // Switching away invalidates an unanswered review even if the same tab
    // is remapped before its scan finishes. A confirmed operation may finish.
    button.connect_unmap(move |_| page.set(page.get().wrapping_add(1)));
    button.connect_clicked(move |btn| {
        if !btn.is_sensitive() || !btn.is_mapped() || !run.current() {
            return;
        }
        btn.set_sensitive(false);
        run.message(tr(loc, "正在检查…", "Checking…"));
        let step = Request {
            row: run.clone(),
            page: run.page.get(),
        };
        run.coord.spawn_scoped(
            &run.rt,
            async move {
                tokio::task::spawn_blocking(move || target.review())
                    .await
                    .unwrap_or(Err(CleanupIssue::Unavailable))
            },
            move |result| step.present(result),
        );
    });
    tile
}

#[derive(Clone)]
struct Row {
    button: glib::WeakRef<gtk4::Button>,
    note: glib::WeakRef<gtk4::Label>,
    page: Rc<Cell<u64>>,
    generation: u64,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    target: Target,
}

impl Row {
    fn current(&self) -> bool {
        !self.rt.read_only_mode && self.generation == self.coord.generation()
    }

    fn message(&self, s: &str) {
        if self.current()
            && let Some(note) = self.note.upgrade()
        {
            note.set_label(s);
        }
    }
}

struct Request {
    row: Row,
    page: u64,
}

impl Drop for Request {
    fn drop(&mut self) {
        if self.row.current()
            && let Some(button) = self.row.button.upgrade()
        {
            button.set_sensitive(true);
        }
    }
}

impl Request {
    fn anchor(&self) -> Option<gtk4::Button> {
        self.row.button.upgrade().filter(|button| {
            self.row.current() && button.is_mapped() && self.row.page.get() == self.page
        })
    }

    fn present(self, result: Result<CleanupReview, CleanupIssue>) {
        let loc = self.row.loc;
        let Some(button) = self.anchor() else {
            self.row.message(tr(
                loc,
                "检查已失效，请重新检查。",
                "Review expired. Check again.",
            ));
            return;
        };
        let review = match result {
            Ok(review) => review,
            Err(e) => {
                self.row.message(issue(loc, e));
                return;
            }
        };
        let stats = review.summary();
        let summary = overview(loc, stats);
        self.row.message(&summary);
        if stats.items == 0 {
            return;
        }
        dialog::present(self, &button, review, &summary);
    }

    fn apply(self, review: CleanupReview) {
        let loc = self.row.loc;
        if self.anchor().is_none() {
            self.row.message(tr(
                loc,
                "检查已失效，请重新检查。",
                "Review expired. Check again.",
            ));
            return;
        }
        self.row
            .message(tr(loc, "正在复核并清理…", "Verifying and cleaning…"));
        let coord = self.row.coord.clone();
        let rt = self.row.rt.clone();
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        coord.spawn_scoped(
            &rt,
            async move { tokio::task::spawn_blocking(move || review.apply()).await },
            move |result| {
                let _hold = hold;
                match result {
                    Ok(Ok(done)) => self.row.message(&feedback(loc, done)),
                    Ok(Err(e)) => self.row.message(issue(loc, e)),
                    Err(_) => self.row.message(tr(
                        loc,
                        "无法确认清理进度，请重新检查。",
                        "Progress unknown. Review the folder again.",
                    )),
                }
            },
        );
    }
}
