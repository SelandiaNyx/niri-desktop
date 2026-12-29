//! A metadata row and the on-demand, unprivileged comparison panel.
//! The view has to show the full proposal before exposing Apply. Review
//! data never leaves the current view or reaches the diagnostic log.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{PacFileAccess, PacFileEntry, PacFileReview, PacReviewError};
use std::rc::Rc;
use std::time::Duration;

use super::helpers::{
    PAC_PATH_MAX_CHARS, format_pac_kind_badge, format_pac_status_badge,
    sanitize_pacnew_display_text,
};
use super::pacnew_card::PacnewRowCtx;
use crate::domains::{configure_ellipsize, make_pill_button, set_badge_state};

mod transaction;
use transaction::{Action, action_button, message};

pub(super) fn build_pacnew_entry_row(entry: &PacFileEntry, ctx: &Rc<PacnewRowCtx>) -> gtk4::Box {
    let loc = ctx.loc;
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);

    let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let kind_badge = gtk4::Label::new(Some(format_pac_kind_badge(entry.kind)));
    kind_badge.add_css_class("nd-badge");
    kind_badge.add_css_class("nd-badge-accent");

    let (st_txt, st_kind) = format_pac_status_badge(entry, loc);
    let st_badge = gtk4::Label::new(Some(st_txt));
    st_badge.add_css_class("nd-badge");
    set_badge_state(&st_badge, st_kind, st_txt);

    let pac_disp =
        sanitize_pacnew_display_text(&entry.pac_path.display().to_string(), PAC_PATH_MAX_CHARS);
    let pac_lbl = gtk4::Label::new(Some(&pac_disp));
    pac_lbl.add_css_class("nd-row-title");
    pac_lbl.add_css_class("nd-user-content");
    pac_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pac_lbl, 42);

    top_line.append(&kind_badge);
    top_line.append(&st_badge);
    top_line.append(&pac_lbl);
    col.append(&top_line);

    let live_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let pair_prefix = gtk4::Label::new(Some(tr(loc, "对应现行配置：", "Paired live config:")));
    pair_prefix.add_css_class("nd-caption");
    let live_disp =
        sanitize_pacnew_display_text(&entry.live_path.display().to_string(), PAC_PATH_MAX_CHARS);
    let live_lbl = gtk4::Label::new(Some(&live_disp));
    live_lbl.add_css_class("nd-caption");
    live_lbl.add_css_class("nd-user-content");
    live_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&live_lbl, 46);
    live_row.append(&pair_prefix);
    live_row.append(&live_lbl);
    col.append(&live_row);

    row.append(&col);
    if matches!(
        entry.access,
        PacFileAccess::Compare | PacFileAccess::CandidateOnly
    ) {
        let title = if entry.access == PacFileAccess::Compare {
            tr(loc, "对比", "Compare")
        } else {
            tr(loc, "查看", "View")
        };
        let button = make_pill_button(title, false);
        button.set_valign(gtk4::Align::Center);
        button.update_property(&[gtk4::accessible::Property::Label(&format!(
            "{title} {pac_disp}"
        ))]);
        button.set_tooltip_text(Some(tr(
            loc,
            "以当前用户身份读取公开文本，不请求管理员权限。",
            "Read public text as the current user without elevation.",
        )));
        let entry = entry.clone();
        let weak = Rc::downgrade(ctx);
        button.connect_clicked(move |button| {
            if button.is_mapped()
                && button.is_sensitive()
                && let Some(view) = weak.upgrade()
            {
                inspect(&view, &entry);
            }
        });
        row.append(&button);
    }
    row
}

fn inspect(view: &Rc<PacnewRowCtx>, entry: &PacFileEntry) {
    if !view.gate.idle() {
        return;
    }
    view.clear_preview();
    let Some(ticket) = view.begin() else { return };
    let loc = view.loc;
    let weak = Rc::downgrade(view);
    let entry = entry.clone();
    let target = entry.pac_path.to_string_lossy().into_owned();
    view.panel.append(&caption(tr(
        loc,
        "正在核对文件来源和权限…",
        "Checking file ownership and permissions…",
    )));
    view.panel.set_visible(true);
    view.coord.spawn_scoped(
        &view.rt,
        async move {
            tokio::time::timeout(
                Duration::from_secs(5),
                tokio::task::spawn_blocking(move || PacFileReview::open(&entry)),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(Err(PacReviewError::Unavailable))
        },
        move |result| {
            let Some(view) = weak.upgrade().filter(|v| v.finish(ticket)) else {
                return;
            };
            if !view.panel.is_mapped() {
                view.clear_preview();
                return;
            }
            match result {
                Ok(review) => {
                    let tab =
                        if review.live().is_some() && review.live() != Some(review.candidate()) {
                            Tab::Diff
                        } else {
                            Tab::Candidate
                        };
                    show(&view, &target, &review, tab);
                }
                Err(error) => {
                    header(&view, &target);
                    view.panel.append(&caption(message(error, loc)));
                }
            }
        },
    );
}

fn caption(copy: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(copy));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class("nd-caption");
    label
}

fn header(view: &Rc<PacnewRowCtx>, title: &str) {
    view.clear_preview();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let name = gtk4::Label::new(Some(title));
    name.add_css_class("nd-user-content");
    name.add_css_class("nd-row-title");
    name.set_xalign(0.0);
    name.set_hexpand(true);
    configure_ellipsize(&name, 52);
    name.set_tooltip_text(Some(title));
    row.append(&name);
    let close = make_pill_button(tr(view.loc, "关闭预览", "Close preview"), false);
    let weak = Rc::downgrade(view);
    close.connect_clicked(move |button| {
        if button.is_mapped()
            && let Some(view) = weak.upgrade().filter(|v| v.gate.idle())
        {
            view.clear_preview();
        }
    });
    row.append(&close);
    view.panel.append(&row);
    view.panel.set_visible(true);
}

fn append_text(view: &PacnewRowCtx, title: &str, body: &str) {
    let loc = view.loc;
    let buffer = gtk4::TextBuffer::new(None);
    buffer.set_text(body);
    let text = gtk4::TextView::with_buffer(&buffer);
    text.set_editable(false);
    text.set_monospace(true);
    text.set_top_margin(6);
    text.set_bottom_margin(6);
    text.set_left_margin(10);
    text.set_right_margin(10);
    text.add_css_class("nd-code-editor");
    text.add_css_class("nd-user-content");
    text.update_property(&[gtk4::accessible::Property::Label(title)]);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .hexpand(true)
        .child(&text)
        .build();
    scroll.add_css_class("nd-code-scroll");
    view.panel.append(&scroll);
    if body.is_empty() {
        view.panel
            .append(&caption(tr(loc, "此文件为空。", "This file is empty.")));
    } else if !body.ends_with('\n') {
        view.panel.append(&caption(tr(
            loc,
            "文件末尾没有换行符。",
            "No final newline.",
        )));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Diff,
    Live,
    Candidate,
}

fn show(view: &Rc<PacnewRowCtx>, target: &str, review: &PacFileReview, tab: Tab) {
    let loc = view.loc;
    header(view, target);
    let same = review.live() == Some(review.candidate());
    let writable = review.can_apply() && !view.rt.read_only_mode;
    let note = if same {
        tr(
            loc,
            "内容完全一致。候选文件将保留。",
            "The contents match exactly. The candidate is kept.",
        )
    } else if review.live().is_none() {
        tr(
            loc,
            "未找到现行文件，仅可查看候选文本。",
            "The live file is missing. Only the candidate can be viewed.",
        )
    } else if view.rt.read_only_mode {
        tr(loc, "只读预览模式。", "Read-only preview.")
    } else if writable {
        tr(
            loc,
            "此项符合受管增补规则。请查看候选全文，原候选文件将保留。",
            "This addition meets the managed file rules. Review the complete candidate. The candidate file is kept.",
        )
    } else {
        tr(
            loc,
            "仅供对比。只有少数受管配置可增补，必须保留现行全文并通过校验。",
            "Comparison only. Only a few managed files allow additions that preserve all original lines and pass validation.",
        )
    };
    view.panel.append(&caption(note));
    let diff = tr(loc, "差异", "Changes");
    let live = tr(loc, "现行全文", "Live text");
    let candidate = tr(loc, "候选全文", "Candidate text");
    if review.live().is_some() && !same {
        let tabs = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        for (kind, label) in [
            (Tab::Diff, diff),
            (Tab::Live, live),
            (Tab::Candidate, candidate),
        ] {
            let button = make_pill_button(label, tab == kind);
            button.set_sensitive(tab != kind);
            let weak = Rc::downgrade(view);
            let review = review.clone();
            let target = target.to_owned();
            button.connect_clicked(move |button| {
                if button.is_mapped()
                    && button.is_sensitive()
                    && let Some(view) = weak.upgrade().filter(|v| v.gate.idle())
                {
                    show(&view, &target, &review, kind);
                }
            });
            tabs.append(&button);
        }
        view.panel.append(&tabs);
    }
    match tab {
        Tab::Diff => {
            let text = review.diff().replace(
                "\n\\ No newline at end of file\n",
                tr(
                    loc,
                    "\n\\ 文件末尾没有换行符\n",
                    "\n\\ No newline at end of file\n",
                ),
            );
            append_text(view, diff, &text);
        }
        Tab::Live => append_text(view, live, review.live().unwrap_or_default()),
        Tab::Candidate => {
            append_text(view, candidate, review.candidate());
            if writable && let Some(path) = target.strip_suffix(".pacnew") {
                action_button(view, path, Action::Apply(review.clone()));
            }
        }
    }
}
