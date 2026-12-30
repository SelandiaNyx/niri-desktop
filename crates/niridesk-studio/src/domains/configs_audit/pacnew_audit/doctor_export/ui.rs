//! The existing system-audit card owns this inset. A pending native chooser
//! belongs to the current visit only. A confirmed write is allowed to finish
//! without retaining the window or revealing its path on another page.

use super::*;
use crate::domains::{DomainCoordinator, make_pill_button};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

impl Issue {
    pub(super) fn text(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Chooser => tr(
                loc,
                "无法打开保存窗口。请重试。",
                "Could not open the save dialog. Try again.",
            ),
            Self::Name => tr(
                loc,
                "请选择本地文件，文件名不能含控制字符。",
                "Choose a local file name without control characters.",
            ),
            Self::Folder => tr(
                loc,
                "请选择自己的文件夹，避开符号链接和允许他人写入的目录。",
                "Choose a folder you own, without symbolic links or shared write access.",
            ),
            Self::Occupied => tr(
                loc,
                "已有同名项目，未覆盖。请选择新文件名。",
                "That name is taken. Choose a new name. Nothing was overwritten.",
            ),
            Self::Changed => tr(
                loc,
                "文件夹已变化或正忙。请重新选择。",
                "The folder changed or is busy. Choose it again.",
            ),
            Self::Missing => tr(
                loc,
                "未找到配套的诊断工具。请检查安装。",
                "The diagnostic tool is missing. Check the installation.",
            ),
            Self::Incompatible => tr(
                loc,
                "诊断工具不支持安全导出。请将桌面管理器和诊断工具一同更新。",
                "This diagnostic tool does not support safe export. Update Studio and its tools together.",
            ),
            Self::Timeout => tr(
                loc,
                "导出超时，文件可能已经写入。请先检查目录。",
                "The export timed out. Check the folder before trying again.",
            ),
            Self::Unverified => tr(
                loc,
                "未能确认导出结果。请检查所选文件夹，暂勿分享。",
                "The export could not be verified. Check the folder before sharing.",
            ),
            Self::Prepare => tr(
                loc,
                "无法准备诊断摘要，请稍后重试。",
                "Could not prepare the diagnostic summary. Try again later.",
            ),
        }
    }
}

fn button_text(loc: UiLocale) -> &'static str {
    tr(loc, "导出诊断包…", "Export report…")
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label
}

fn conclusion(saved: &Saved, loc: UiLocale) -> String {
    let summary = format_doctor_bundle_success(&saved.summary, loc);
    let detail = match saved.journal {
        Journal::Skipped => tr(loc, "未读取日志。", "Journal skipped.").to_string(),
        Journal::Unavailable => tr(
            loc,
            "未能获取日志统计，其他检查已保存。",
            "Journal counts unavailable. Other checks were saved.",
        )
        .into(),
        Journal::NoVisibleEntries => tr(
            loc,
            "未见可读取的警告记录。",
            "No matching events were visible.",
        )
        .into(),
        Journal::Counted(n) => format!(
            "{n} {}",
            tr(
                loc,
                "条警告及更严重事件。",
                "warnings or more severe events."
            )
        ),
    };
    format!("{summary}\n{detail}")
}

#[derive(Default)]
struct Visit {
    ticket: Cell<u64>,
    choosing: RefCell<Option<gio::Cancellable>>,
    writing: Cell<bool>,
}

#[derive(Clone)]
pub(super) struct View {
    visit: Rc<Visit>,
    button: glib::WeakRef<gtk4::Button>,
    counts: glib::WeakRef<gtk4::CheckButton>,
    status: glib::WeakRef<gtk4::Label>,
    path: glib::WeakRef<gtk4::Label>,
    loc: UiLocale,
    read_only: bool,
}

impl View {
    fn controls(&self, active: bool, label: &str) {
        if let Some(button) = self.button.upgrade() {
            button.set_label(label);
            button.set_sensitive(active && !self.read_only);
        }
        if let Some(counts) = self.counts.upgrade() {
            counts.set_sensitive(active && !self.read_only);
        }
    }

    fn show(&self, text: &str, path: Option<&str>, failed: bool) {
        if let Some(label) = self.status.upgrade() {
            if failed {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
        if let Some(label) = self.path.upgrade() {
            label.set_text(path.unwrap_or_default());
            label.set_tooltip_text(path);
            label.set_visible(path.is_some());
        }
    }

    fn mapped(&self) -> bool {
        self.button
            .upgrade()
            .is_some_and(|button| button.is_mapped() && button.root().is_some())
    }

    pub(super) fn begin(&self) -> Option<(u64, gio::Cancellable)> {
        if self.read_only
            || self.visit.writing.get()
            || self.visit.choosing.borrow().is_some()
            || !self.mapped()
        {
            return None;
        }
        let ticket = self.visit.ticket.get().wrapping_add(1);
        let token = gio::Cancellable::new();
        self.visit.ticket.set(ticket);
        self.visit.choosing.replace(Some(token.clone()));
        self.controls(false, button_text(self.loc));
        Some((ticket, token))
    }

    fn leave(&self) {
        let old = self.visit.choosing.take();
        if let Some(cancel) = old {
            self.visit
                .ticket
                .set(self.visit.ticket.get().wrapping_add(1));
            self.controls(true, button_text(self.loc));
            cancel.cancel();
        }
    }

    // The native callback may arrive after unmap or a locale rebuild. Check
    // and consume the ticket exactly once, including the cancellation path.
    pub(super) fn selected(
        &self,
        ticket: u64,
        result: Result<gio::File, glib::Error>,
    ) -> Option<PathBuf> {
        if self.visit.ticket.get() != ticket || self.visit.choosing.take().is_none() {
            return None;
        }
        self.controls(true, button_text(self.loc));
        if self.read_only || !self.mapped() {
            return None;
        }
        let path = match result {
            Ok(file) if file.is_native() => file.path(),
            Ok(_) => None,
            Err(err) => {
                if !err.matches(gtk4::DialogError::Cancelled)
                    && !err.matches(gtk4::DialogError::Dismissed)
                    && !err.matches(gio::IOErrorEnum::Cancelled)
                {
                    self.show(Issue::Chooser.text(self.loc), None, true);
                }
                return None;
            }
        };
        let Some(path) = path.filter(|p| p.is_absolute() && p.to_str().is_some_and(safe_text))
        else {
            self.show(Issue::Name.text(self.loc), None, true);
            return None;
        };
        self.visit.writing.set(true);
        self.controls(false, tr(self.loc, "导出中…", "Exporting…"));
        self.show(
            tr(
                self.loc,
                "正在生成并核实诊断包…",
                "Creating and verifying the report…",
            ),
            None,
            false,
        );
        Some(ensure_tar_gz_extension(path))
    }

    pub(super) fn finish(&self, ticket: u64, result: Result<Saved, Issue>) {
        if self.visit.ticket.get() != ticket || !self.visit.writing.replace(false) {
            return;
        }
        self.controls(true, button_text(self.loc));
        match result {
            Ok(saved) => {
                self.show(
                    &conclusion(&saved, self.loc),
                    Some(&saved.summary.path),
                    false,
                );
                if let Some(counts) = self.counts.upgrade() {
                    counts.set_active(false);
                }
            }
            Err(why) => self.show(why.text(self.loc), None, true),
        }
    }
}

pub(super) fn widgets(loc: UiLocale, read_only: bool) -> (gtk4::Box, View) {
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.add_css_class("nd-inset");
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let title = gtk4::Label::new(Some(tr(loc, "诊断摘要包", "Diagnostic summary")));
    title.add_css_class("nd-row-title");
    title.set_hexpand(true);
    title.set_xalign(0.0);
    title.set_wrap(true);
    let button = make_pill_button(button_text(loc), false);
    button.set_valign(gtk4::Align::Center);
    row.append(&title);
    row.append(&button);
    body.append(&row);
    body.append(&caption(tr(loc,
        "保存内核系列、内存、显卡数量、配置校验和服务状态，不含配置或日志原文。请选择新文件名，扩展名会自动补齐。文件未加密，分享前请先检查。",
        "Includes the kernel series, memory, GPU count, config checks and service status. No configuration or log text. Choose a new name. The extension is added automatically. Review the unencrypted archive before sharing.")));
    let counts = gtk4::CheckButton::with_label(tr(
        loc,
        "按级别统计最近 120 条警告及更严重事件",
        "Count up to 120 recent warnings and errors by severity",
    ));
    counts.set_active(false);
    body.append(&counts);
    let status = caption("");
    status.set_visible(false);
    body.append(&status);
    let path = gtk4::Label::new(None);
    path.set_selectable(true);
    path.set_xalign(0.0);
    path.set_ellipsize(pango::EllipsizeMode::Middle);
    path.add_css_class("nd-caption");
    path.add_css_class("nd-user-content");
    path.set_visible(false);
    body.append(&path);
    let view = View {
        visit: Rc::new(Visit::default()),
        button: button.downgrade(),
        counts: counts.downgrade(),
        status: status.downgrade(),
        path: path.downgrade(),
        loc,
        read_only,
    };
    if read_only {
        view.controls(false, button_text(loc));
        body.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    let leaving = view.clone();
    button.connect_unmap(move |_| leaving.leave());
    (body, view)
}

pub(in super::super) fn strip(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (body, view) = widgets(loc, runtime.read_only_mode);
    let Some(button) = view.button.upgrade() else {
        return body;
    };
    let rt = runtime.clone();
    let coordinator = coord.clone();
    button.connect_clicked(move |button| {
        let Some(window) = button
            .root()
            .and_then(|root| root.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        let Some((ticket, token)) = view.begin() else {
            return;
        };
        let generation = coordinator.generation();
        let counts = view
            .counts
            .upgrade()
            .is_some_and(|choice| choice.is_active());
        let chooser = gtk4::FileDialog::builder()
            .modal(true)
            .title(tr(loc, "新建诊断包", "Save a new diagnostic archive"))
            .build();
        let filename = default_doctor_bundle_path();
        chooser.set_initial_name(filename.file_name().and_then(OsStr::to_str));
        let rt = rt.clone();
        let coord = coordinator.clone();
        let panel = view.clone();
        chooser.save(Some(&window), Some(&token), move |response| {
            if coord.generation() != generation {
                panel.leave();
                return;
            }
            let Some(dest) = panel.selected(ticket, response) else {
                return;
            };
            let socket = rt.socket_path.clone();
            let hold = gio::Application::default().map(|app| app.hold());
            coord.spawn_scoped(
                &rt,
                export_doctor_bundle_via_ctl(dest, socket, counts),
                move |saved| {
                    let _hold = hold;
                    panel.finish(ticket, saved);
                },
            );
        });
    });
    body
}
