//! Plain-text confirmation of exactly the immutable change to be submitted.
//! Render paths and control characters literally. Keep large reviews readable
//! with bounded UTF-8 pages. Closing or pressing Enter always cancels.

use super::super::diff_validate::review_path;
use super::super::session::{Editor, Phase};
use super::{Change, Review};
use crate::domains::make_pill_button;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::cell::Cell;
use std::rc::Rc;

const PAGE_BYTES: usize = 32 * 1024;

fn pages(text: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut rest = text;
    while rest.len() > PAGE_BYTES {
        let end = rest.floor_char_boundary(PAGE_BYTES);
        let cut = rest[..end]
            .rfind('\n')
            .filter(|i| *i > PAGE_BYTES / 2)
            .map_or(end, |i| i + 1);
        result.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    result.push(rest);
    result
}

pub(crate) fn review_pane(target: &str, diff: &str, loc: UiLocale) -> gtk4::Box {
    let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let path = gtk4::Label::new(Some(target));
    path.add_css_class("nd-user-content");
    path.set_selectable(true);
    path.set_wrap(true);
    path.set_wrap_mode(pango::WrapMode::Char);
    path.set_max_width_chars(52);
    path.set_xalign(0.0);
    pane.append(&path);
    // A modal can be narrower than one diff line. Let its display wrap
    // without inserting line breaks into the copyable, paged source.
    let view = gtk4::TextView::builder()
        .wrap_mode(gtk4::WrapMode::WordChar)
        .editable(false)
        .monospace(true)
        .build();
    view.add_css_class("nd-code-editor");
    view.add_css_class("nd-user-content");
    view.buffer().set_enable_undo(false);
    view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "待确认的差异",
        "Changes for review",
    ))]);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(170)
        .min_content_width(280)
        .hexpand(true)
        .child(&view)
        .build();
    scroll.add_css_class("nd-code-scroll");
    pane.append(&scroll);
    let parts = pages(diff);
    view.buffer().set_text(parts[0]);
    if parts.len() > 1 {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let prev = make_pill_button(tr(loc, "上一页", "Previous"), false);
        let next = make_pill_button(tr(loc, "下一页", "Next"), false);
        let label = gtk4::Label::new(Some(&format!("1 / {}", parts.len())));
        label.set_hexpand(true);
        prev.set_sensitive(false);
        row.append(&prev);
        row.append(&label);
        row.append(&next);
        pane.append(&row);
        let chunks = Rc::new(parts.into_iter().map(str::to_owned).collect::<Vec<_>>());
        let page = Rc::new(Cell::new(0_usize));
        for (button, forward) in [(&prev, false), (&next, true)] {
            let prev = prev.downgrade();
            let next = next.downgrade();
            let view = view.downgrade();
            let label = label.downgrade();
            let scroll = scroll.downgrade();
            let page = page.clone();
            let chunks = chunks.clone();
            button.connect_clicked(move |_| {
                let n = page.get();
                let i = if forward {
                    (n + 1).min(chunks.len() - 1)
                } else {
                    n.saturating_sub(1)
                };
                page.set(i);
                if let Some(view) = view.upgrade() {
                    view.buffer().set_text(&chunks[i]);
                }
                if let Some(scroll) = scroll.upgrade() {
                    scroll.vadjustment().set_value(0.0);
                }
                if let Some(label) = label.upgrade() {
                    label.set_text(&format!("{} / {}", i + 1, chunks.len()));
                }
                if let Some(prev) = prev.upgrade() {
                    prev.set_sensitive(i > 0);
                }
                if let Some(next) = next.upgrade() {
                    next.set_sensitive(i + 1 < chunks.len());
                }
            });
        }
    }
    pane
}

fn heading(undo: bool, exists: bool, deleting: bool, loc: UiLocale) -> &'static str {
    match (undo, exists, deleting) {
        (true, _, true) => tr(
            loc,
            "撤销首次创建并删除文件？",
            "Undo creation and remove this file?",
        ),
        (true, false, _) => tr(loc, "恢复已删除的配置文件？", "Restore the deleted file?"),
        (true, true, _) => tr(loc, "撤销上次配置更改？", "Undo the last change?"),
        (false, false, _) => tr(loc, "创建配置文件？", "Create this configuration file?"),
        _ => tr(loc, "保存这些更改？", "Save these changes?"),
    }
}

pub(in super::super) fn review_dialog(
    title: &str,
    detail: &str,
    path: &str,
    diff: &str,
    undo: bool,
    loc: UiLocale,
) -> libadwaita::AlertDialog {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(detail)
        .build();
    let pane = review_pane(path, diff, loc);
    dialog.set_extra_child(Some(&pane));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "commit",
        if undo {
            tr(loc, "确认撤销", "Undo")
        } else {
            tr(loc, "确认保存", "Save")
        },
    );
    dialog.set_response_appearance(
        "commit",
        if undo {
            libadwaita::ResponseAppearance::Destructive
        } else {
            libadwaita::ResponseAppearance::Suggested
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}
impl Editor {
    pub(super) fn confirm_review(self: &Rc<Self>, review: Review) {
        let loc = self.loc;
        let doc = &review.document;
        let Some(window) = self
            .ui
            .card
            .upgrade()
            .and_then(|card| card.root())
            .and_then(|root| root.downcast::<gtk4::Window>().ok())
        else {
            self.finish();
            return;
        };
        let ticket = self.start(Phase::Confirming);
        let undo = matches!(review.change, Change::Undo);
        let deleting = matches!(review.change.target(doc), Some(None));
        let detail = if let Some(niri) = &review.niri {
            super::niri::explain(loc, niri)
        } else if doc.entry().requires_polkit {
            tr(
                loc,
                "确认目标和差异后将请求管理员授权。",
                "Confirm the target and changes to request authorization.",
            )
        } else {
            tr(
                loc,
                "请核对目标和差异。关联应用可能会重新载入配置。",
                "Check the target and changes. Affected apps may reload their settings.",
            )
        };
        let mut path = review_path(&doc.entry().path);
        if let Some(target) = review.niri.as_ref().and_then(|r| r.linked_destination()) {
            path.push_str("\n→ ");
            path.push_str(&review_path(target));
        }
        let dialog = review_dialog(
            heading(undo, doc.exists(), deleting, loc),
            detail,
            &path,
            &review.diff,
            undo,
            loc,
        );
        self.ask_review(review, ticket, dialog, &window, false);
    }

    fn ask_review(
        self: &Rc<Self>,
        review: Review,
        ticket: u64,
        dialog: libadwaita::AlertDialog,
        window: &gtk4::Window,
        acknowledged: bool,
    ) {
        let weak = Rc::downgrade(self);
        let loc = self.loc;
        let parent = window.downgrade();
        self.review_prompt.set(Some(&dialog));
        dialog.choose(Some(window), gio::Cancellable::NONE, move |answer| {
            let Some(ed) = weak
                .upgrade()
                .filter(|ed| ed.accepts(ticket, &review.document))
            else {
                return;
            };
            ed.review_prompt.set(None);
            if answer == "commit" && ed.allows(&review.document, &review.change) {
                let expected = match &review.change {
                    Change::Save(proposed) => proposed.as_str(),
                    Change::Undo => review.document.text(),
                };
                if ed.draft().as_deref() != Some(expected) {
                    ed.coord.editor_dirty.set(true);
                    ed.status(
                        tr(
                            loc,
                            "草稿已变化，请重新审阅。",
                            "The draft changed. Review it again.",
                        ),
                        true,
                    );
                    ed.finish();
                    return;
                }
                if !acknowledged
                    && let Some(niri) = review.niri.as_ref()
                    && niri.warning().requires_confirmation()
                {
                    let Some(window) = parent.upgrade() else {
                        ed.finish();
                        return;
                    };
                    let dialog = super::niri::risk_dialog(
                        loc,
                        niri.warning(),
                        matches!(review.change, Change::Undo),
                    );
                    let ticket = ed.start(Phase::Confirming);
                    ed.ask_review(review, ticket, dialog, &window, true);
                } else {
                    ed.commit(review, acknowledged);
                }
            } else {
                ed.status(
                    tr(
                        loc,
                        "已取消，编辑内容已保留。",
                        "Cancelled. Your draft was kept.",
                    ),
                    false,
                );
                ed.finish();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_modal_wraps_without_altering_the_reviewed_text() {
        crate::run_on_adw_test_thread(|| {
            let text = format!("+{}\n-{}", "long_value".repeat(65), "旧值".repeat(200));
            for loc in UiLocale::ALL {
                let pane = review_pane("a/long/name", &text, loc);
                let scroll = pane
                    .last_child()
                    .unwrap()
                    .downcast::<gtk4::ScrolledWindow>()
                    .unwrap();
                let view = scroll
                    .child()
                    .unwrap()
                    .downcast::<gtk4::TextView>()
                    .unwrap();
                assert_eq!(view.wrap_mode(), gtk4::WrapMode::WordChar);
                assert_eq!(scroll.hscrollbar_policy(), gtk4::PolicyType::Never);
                let buf = view.buffer();
                let (first, last) = buf.bounds();
                assert_eq!(buf.text(&first, &last, true).as_str(), text);
                assert!(pane.measure(gtk4::Orientation::Horizontal, -1).0 <= 320);
            }
        });
    }
    #[test]
    fn long_lines_and_multibyte_page_edges_are_lossless() {
        let body = format!(
            "{}\n{}",
            "字".repeat(PAGE_BYTES),
            "hello\n".repeat(PAGE_BYTES)
        );
        let parts = pages(&body);
        assert!(parts.len() > 1 && parts.iter().all(|page| page.len() <= PAGE_BYTES));
        assert_eq!(parts.concat(), body);
        for loc in UiLocale::ALL {
            assert_ne!(
                heading(true, true, true, loc),
                heading(true, true, false, loc)
            );
            assert_ne!(
                heading(false, true, false, loc),
                heading(false, false, false, loc)
            );
        }
    }
}
