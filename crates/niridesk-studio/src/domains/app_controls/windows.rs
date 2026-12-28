//! On-demand Niri window controls. Each row is bound to a verified handle,
//! never to the active window or to a fuzzy name. A remap or a later refresh
//! invalidates earlier reads. Never repeat a close after a lost acknowledgement.

use std::{cell::Cell, collections::HashSet, rc::Rc};

use gtk4::prelude::*;
use libadwaita::prelude::AdwDialogExt;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::apps_and_store::instances::{
    AppWindow, AppWindows, WindowAction as Action, WindowError as Error, WindowResult,
    control_app_window, inspect_app_windows,
};

use super::Controls;
use crate::domains::{
    clear_box_children, configure_ellipsize, make_pill_button, process_actions::target_issue,
};

fn error(loc: UiLocale, issue: &Error) -> &'static str {
    match issue {
        Error::Unavailable => tr(loc, "无法连接窗口管理器。", "Window manager unavailable."),
        Error::Changed => tr(
            loc,
            "窗口或应用入口已变化，请刷新后重选。",
            "The window or application changed. Refresh and select it again.",
        ),
        Error::Unconfirmed => tr(
            loc,
            "无法确认结果，请查看窗口状态。",
            "Result unconfirmed. Check the window before trying again.",
        ),
        Error::Preference => tr(
            loc,
            "核心设置已变化或部分核心不可用，请重新选择。",
            "The saved CPUs changed or are unavailable. Review your selection.",
        ),
        Error::Process(issue) => target_issue(loc, issue),
    }
}

fn result_text(loc: UiLocale, result: Result<WindowResult, Error>) -> String {
    match result {
        Err(e) => error(loc, &e).to_owned(),
        Ok(WindowResult::Focused) => tr(
            loc,
            "已切换到所选窗口。",
            "Switched to the selected window.",
        )
        .into(),
        Ok(WindowResult::Closed) => tr(loc, "窗口已关闭。", "Window closed.").into(),
        Ok(WindowResult::Pending) => tr(
            loc,
            "已请求关闭，等待应用处理。",
            "Close requested. Waiting for the application.",
        )
        .into(),
        Ok(WindowResult::Affinity(change)) => {
            let (n, gone) = (change.updated, change.exited);
            match loc {
                UiLocale::ZhCn => format!("已更新 {n} 个线程，另有 {gone} 个线程已退出。"),
                UiLocale::EnUs => format!("Threads updated {n} · already exited {gone}"),
            }
        }
    }
}

struct Panel {
    controls: Rc<Controls>,
    list: glib::WeakRef<gtk4::Box>,
    refresh: glib::WeakRef<gtk4::Button>,
    message: glib::WeakRef<gtk4::Label>,
    generation: Cell<u64>,
    acting: Cell<bool>,
}

fn explanation(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(34)
        .build();
    label.add_css_class("nd-caption");
    label
}

impl Controls {
    pub(crate) fn windows(self: &Rc<Self>) -> gtk4::Box {
        let loc = self.loc;
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-inset");
        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title = gtk4::Label::new(Some(tr(loc, "运行中的窗口", "Running windows")));
        title.add_css_class("nd-row-title");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        header.append(&title);
        let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
        header.append(&refresh);
        card.append(&header);
        let message = explanation("");
        message.set_visible(false);
        card.append(&message);
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.append(&list);
        let panel = Rc::new(Panel {
            controls: self.clone(),
            list: list.downgrade(),
            refresh: refresh.downgrade(),
            message: message.downgrade(),
            generation: Cell::new(0),
            acting: Cell::new(false),
        });
        let reload = panel.clone();
        refresh.connect_clicked(move |_| reload.reload(true));
        let on_map = panel.clone();
        card.connect_map(move |_| on_map.reload(true));
        card.connect_unmap(move |_| {
            panel.invalidate();
        });
        card
    }
}

impl Panel {
    fn invalidate(&self) -> u64 {
        let next = self.generation.get().wrapping_add(1);
        self.generation.set(next);
        next
    }

    fn reload(self: &Rc<Self>, refresh_prefs: bool) {
        if self.acting.get() {
            return;
        }
        let (Some(list), Some(button)) = (self.list.upgrade(), self.refresh.upgrade()) else {
            return;
        };
        if refresh_prefs {
            self.controls.refresh();
            if let Some(message) = self.message.upgrade() {
                message.set_visible(false);
            }
        }
        let ticket = self.invalidate();
        let loc = self.controls.loc;
        button.set_sensitive(false);
        clear_box_children(&list);
        list.append(&explanation(tr(
            loc,
            "正在核对窗口归属…",
            "Checking window ownership…",
        )));
        let app = self.controls.app.clone();
        let client = self.controls.rt.niri.clone();
        let this = self.clone();
        self.controls.rt.spawn_on_main(
            async move { inspect_app_windows(&client.ok_or(Error::Unavailable)?, &app).await },
            move |result| {
                if this.generation.get() != ticket || !this.controls.feedback.current() {
                    return;
                }
                let Some(list) = this.list.upgrade() else {
                    return;
                };
                if let Some(button) = this.refresh.upgrade() {
                    button.set_sensitive(true);
                }
                clear_box_children(&list);
                match result {
                    Ok(windows) => this.render(&list, windows),
                    Err(e) => list.append(&explanation(error(loc, &e))),
                }
            },
        );
    }

    fn render(self: &Rc<Self>, list: &gtk4::Box, windows: AppWindows) {
        let loc = self.controls.loc;
        if windows.unverified != 0 {
            list.append(&explanation(tr(
                loc,
                "部分窗口无法核实归属，已隐藏相关操作。",
                "Controls are hidden for windows whose ownership could not be verified.",
            )));
        } else if windows.windows.is_empty() {
            list.append(&explanation(tr(
                loc,
                "暂未找到匹配窗口。",
                "No matching windows found.",
            )));
        }
        let mut processes = HashSet::new();
        for window in windows.windows {
            let title = if window.title().is_empty() {
                self.controls.app.localized_name(loc.as_code())
            } else {
                window.title()
            };
            let label = gtk4::Label::new(Some(&format!("{} · {title}", window.pid())));
            label.add_css_class("nd-user-content");
            label.set_xalign(0.0);
            configure_ellipsize(&label, 32);
            list.append(&label);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            let focus = make_pill_button(tr(loc, "切换", "Focus"), window.focused());
            let close = make_pill_button(tr(loc, "请求关闭", "Request close"), false);
            self.bind(&focus, &window, || Action::Focus);
            self.bind(&close, &window, || Action::RequestClose);
            row.append(&focus);
            row.append(&close);
            // Multiple windows commonly share the same process. Make this
            // explicitly process-wide and offer only one action per process.
            if processes.insert(window.pid()) {
                let apply = make_pill_button(tr(loc, "应用核心设置", "Apply CPUs"), false);
                self.controls.describe(&apply, tr(
                    loc,
                    "将已保存的设置用于此进程的所有线程，包括共享进程的其他窗口",
                    "Apply saved settings to all threads, including other windows in this process",
                ));
                let record = self.controls.record.clone();
                self.bind(&apply, &window, move || Action::ApplySavedCpu(record.cpu()));
                row.append(&apply);
            }
            list.append(&row);
        }
    }

    fn bind(
        self: &Rc<Self>,
        button: &gtk4::Button,
        window: &AppWindow,
        action: impl Fn() -> Action + 'static,
    ) {
        self.controls.enable_when_idle(button);
        let this = self.clone();
        let win = window.clone();
        button.connect_clicked(move |_| this.perform(win.clone(), action()));
    }

    fn perform(self: &Rc<Self>, selected: AppWindow, action: Action) {
        let controls = &self.controls;
        let Some(client) = controls.rt.niri.clone() else {
            return;
        };
        if !controls.writable() || self.acting.replace(true) {
            return;
        }
        self.invalidate();
        let Some(lease) = controls.record.begin() else {
            self.acting.set(false);
            return;
        };
        if let Some(button) = self.refresh.upgrade() {
            button.set_sensitive(false);
        }
        let app = controls.app.clone();
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        let this = self.clone();
        controls.rt.spawn_on_main(
            async move { control_app_window(&client, &app, &selected, action).await },
            move |result| {
                let _hold = hold;
                drop(lease);
                this.acting.set(false);
                if !this.controls.feedback.current() {
                    return;
                }
                if matches!(result, Ok(WindowResult::Focused))
                    && let Some(dialog) = this.controls.dialog.upgrade()
                    && dialog.close()
                {
                    return;
                }
                let text = result_text(this.controls.loc, result);
                if let Some(label) = this.message.upgrade()
                    && this.list.upgrade().is_some_and(|list| list.is_mapped())
                {
                    label.set_text(&text);
                    label.set_visible(true);
                    this.reload(false);
                } else {
                    this.controls.feedback.toast(&text);
                }
            },
        );
    }
}
