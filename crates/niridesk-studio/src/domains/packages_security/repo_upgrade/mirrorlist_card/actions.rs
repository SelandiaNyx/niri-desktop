//! Network checks and irreversible user consent are separate operations.
//! Render a paged, immutable diff before Polkit. A later edit, reload,
//! page change or navigation revokes that confirmation, including undo.

use super::super::mirrorlist_helpers::format_mirror_benchmark_summary;
use super::{View, helpers::caption};
use crate::domains::{
    clear_box_children, config_write_error_text, confirm_destructive, make_pill_button,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{MIRROR_PAGE_SIZE, MirrorChange, MirrorProbeStatus, SystemOpsError};
use std::{io::ErrorKind, rc::Rc, time::Duration};

impl View {
    pub(super) fn request_check(self: &Rc<Self>, button: &gtk4::Button) {
        let loc = self.loc;
        let state = self.draft.borrow();
        let Some(ws) = state.as_ref().filter(|ws| !ws.dirty() && ws.installed()) else {
            return;
        };
        let Some(repo) = ws.repositories().first() else {
            return;
        };
        let title = tr(loc, "检查本页镜像", "Check this page");
        let message = tr(
            loc,
            "将直接解析并连接本页已启用的加密镜像，不使用代理。仅检查下列仓库的数据库响应时间，不能确认软件包完整或最新。不会下载软件包或改动文件。",
            "This resolves and contacts active HTTPS mirrors on this page directly, without a proxy. Response time for the repository database below does not verify packages or freshness. No package download or file change.",
        );
        let weak = Rc::downgrade(self);
        let approval = self.gate.prompt();
        confirm_destructive(
            Some(button),
            title,
            &format!("{message}\n\n{repo}"),
            title,
            move || {
                let Some(view) = weak.upgrade().filter(|v| v.gate.allowed(approval)) else {
                    return;
                };
                let Some(ws) = view.draft.borrow().clone() else {
                    return;
                };
                let Some(ticket) = view.begin(tr(
                    loc,
                    "正在检查数据库响应…",
                    "Checking database responses…",
                )) else {
                    return;
                };
                let page = view.page.get();
                view.coord.spawn_scoped(&view.rt,ws.benchmark(page),move|result|{
                let Some(view)=weak.upgrade().filter(|v|v.finish(ticket))else{return};
                match result{
                    Ok(updated)=>{
                        let items=updated.entries().iter().skip(page*MIRROR_PAGE_SIZE).take(MIRROR_PAGE_SIZE)
                            .filter(|e|e.probe_status!=MirrorProbeStatus::Untested);
                        let total=items.clone().count();
                        let measured=items.filter_map(|e|e.rtt_ms);
                        let summary=format_mirror_benchmark_summary(measured.clone().count(),total,measured.min(),loc);
                        view.message.set_text(&summary);
                        view.draft.replace(Some(updated));
                    }
                    Err(_)=>{
                        view.draft.replace(None);
                        view.message.set_text(tr(loc,"无法确认当前配置，已丢弃检测结果。请重新读取。",
                            "The current files could not be verified. Results were discarded. Reload to continue."));
                    }
                }
                view.render();
            })
            },
        );
    }

    pub(super) fn review(self: &Rc<Self>, undo: bool) {
        let loc = self.loc;
        let Some(ws) = self.draft.borrow().clone() else {
            return;
        };
        if self.rt.read_only_mode || if undo { !ws.can_undo() } else { !ws.dirty() } {
            return;
        }
        let Some(ticket) = self.begin(tr(loc, "正在核对更改…", "Verifying changes…"))
        else {
            return;
        };
        let approval = self.gate.prompt();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(move || ws.review(undo)),
                )
                .await
                .ok()
                .and_then(Result::ok)
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.finish(ticket)) else {
                    return;
                };
                if !view.gate.allowed(approval) {
                    view.message.set_text("");
                    view.render();
                    return;
                }
                match result {
                    Some(Ok(change)) => view.show_review(change, undo, 0),
                    Some(Err(e)) => view.failure(&e),
                    None => {
                        view.message.set_text(tr(
                            loc,
                            "核对未完成，未提交更改。",
                            "Review could not finish. Nothing was submitted.",
                        ));
                        view.render();
                    }
                }
            },
        )
    }

    pub(super) fn show_review(self: &Rc<Self>, change: MirrorChange, undo: bool, page: usize) {
        let Some(text) = change.diff_pages().get(page) else {
            return;
        };
        let n = change.diff_pages().len();
        let loc = self.loc;
        self.message.set_text("");
        clear_box_children(&self.panel);
        self.sensitive(false);
        self.panel.set_visible(true);
        let approval = self.gate.prompt();
        let heading = if undo {
            tr(loc, "撤销上次保存", "Undo last save")
        } else {
            tr(loc, "保存镜像调整", "Save mirror edits")
        };
        self.panel
            .append(&caption(&format!("{heading} · {} / {n}", page + 1)));
        self.panel.append(&caption(tr(loc,"减号表示原行，加号表示更改后的行。确认将应用全部页面的更改。",
            "Minus marks original lines and plus marks replacements. Confirmation applies all pages.")));
        let buffer = gtk4::TextBuffer::new(None);
        buffer.set_text(text);
        let review = gtk4::TextView::with_buffer(&buffer);
        review.set_monospace(true);
        review.set_editable(false);
        review.add_css_class("nd-user-content");
        review.add_css_class("nd-code-editor");
        review.update_property(&[gtk4::accessible::Property::Label(heading)]);
        let scroller = gtk4::ScrolledWindow::builder()
            .min_content_height(210)
            .hexpand(true)
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .child(&review)
            .build();
        scroller.add_css_class("nd-code-scroll");
        self.panel.append(&scroller);
        let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        if n > 1 {
            for (title, to) in [
                (tr(loc, "上一页", "Previous"), page.checked_sub(1)),
                (
                    tr(loc, "下一页", "Next"),
                    (page + 1 < n).then_some(page + 1),
                ),
            ] {
                let button = make_pill_button(title, false);
                button.set_sensitive(to.is_some());
                let weak = Rc::downgrade(self);
                let review = change.clone();
                button.connect_clicked(move |_| {
                    if let Some(view) = weak.upgrade().filter(|v| v.gate.allowed(approval))
                        && let Some(to) = to
                    {
                        view.show_review(review.clone(), undo, to)
                    }
                });
                bar.append(&button);
            }
        }
        let back = make_pill_button(tr(loc, "返回", "Back"), false);
        let weak = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade().filter(|v| v.gate.allowed(approval)) {
                view.clear_review();
                view.render();
            }
        });
        bar.append(&back);
        let apply = make_pill_button(heading, true);
        let weak = Rc::downgrade(self);
        apply.connect_clicked(move|button|{
            if !weak.upgrade().is_some_and(|v|v.gate.allowed(approval)&&v.panel.is_mapped()&&!v.rt.read_only_mode){return}
            let weak=weak.clone();
            let exact=change.clone();
            confirm_destructive(Some(button),heading,
                tr(loc,"鉴权后将替换已审阅的镜像列表。只有列表与仓库配置都未改变时才能继续。此操作不会安装或升级软件。",
                    "Authorization replaces the reviewed mirror list only if both files still match. No packages are installed or upgraded."),
                heading,move||{
                    if let Some(view)=weak.upgrade().filter(|v|v.gate.allowed(approval)&&v.panel.is_mapped()){
                        view.apply(exact,undo);
                    }
                })
        });
        bar.append(&apply);
        self.panel.append(&bar);
    }

    fn apply(self: &Rc<Self>, change: MirrorChange, undo: bool) {
        let loc = self.loc;
        self.clear_review();
        let Some(ticket) = self.begin(tr(
            loc,
            "正在等待授权并核对写入结果…",
            "Waiting for authorization and verifying the result…",
        )) else {
            return;
        };
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.rt,change.apply(),move|result|{
            let Some(view)=weak.upgrade().filter(|v|v.finish(ticket))else{return};
            match result{
                Ok(updated)=>{
                    view.draft.replace(Some(updated));
                    view.message.set_text(if undo{
                        tr(loc,"已撤销并核对原有镜像列表。","The original mirror list was restored and verified.")
                    }else{
                        tr(loc,"已保存并核对镜像列表。可审阅并撤销此次保存。","Mirror list saved and verified. You can review and undo this save.")
                    });
                    view.render();
                }
                Err(e)=>view.failure(&e),
            }
        })
    }

    fn failure(self: &Rc<Self>, error: &SystemOpsError) {
        self.message
            .set_text(config_write_error_text(self.loc, error));
        if matches!(error, SystemOpsError::CommandFailed(_))
            || matches!(error,SystemOpsError::Io(e) if matches!(e.kind(),ErrorKind::AlreadyExists|ErrorKind::TimedOut))
        {
            // Never convert an uncertain commit into an automatic retry.
            self.draft.replace(None);
        }
        self.render();
    }
}
