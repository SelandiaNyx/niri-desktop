//! Bind the display card to a short-lived, independently timed preview.
//! Loading the full topology and configuration is off the UI thread. Preserve
//! the selection by connector, reject stale replies and reload from the
//! compositor after every outcome. No cached draft is treated as a success.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::niri::display::{
    DisplayContext, DisplayError, PreviewOutcome, PreviewRequest, display_context, preview_display,
};
use niridesk_sys::{NiriClient, NiriOutput};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tokio::sync::oneshot;

use super::{
    apply_revert,
    model::{EditableMonitor, active_outputs, monitors_differ},
};
use crate::runtime::StudioRuntime;

type ResultOf<T> = Result<T, DisplayError>;
type Monitors = Rc<RefCell<Vec<EditableMonitor>>>;

pub(super) struct Panel {
    pub runtime: StudioRuntime,
    pub loc: UiLocale,
    pub monitors: Monitors,
    pub baseline: Monitors,
    pub selected_idx: Rc<Cell<usize>>,
    pub revision: Rc<Cell<Option<[u8; 32]>>>,
    pub can_undo: Rc<Cell<bool>>,
    pub peers: Rc<RefCell<Vec<NiriOutput>>>,
    pub suppress: Rc<Cell<bool>>,
    pub active: Rc<Cell<bool>>,
    pub sync: Rc<dyn Fn()>,
    pub host: glib::WeakRef<gtk4::Overlay>,
    pub toasts: glib::WeakRef<libadwaita::ToastOverlay>,
    pub body: glib::WeakRef<gtk4::Box>,
    pub status: glib::WeakRef<gtk4::Label>,
    pub hero: glib::WeakRef<gtk4::Label>,
    pub selection: glib::WeakRef<gtk4::DropDown>,
    pub apply: glib::WeakRef<gtk4::Button>,
    pub undo: glib::WeakRef<gtk4::Button>,
    pub refresh: glib::WeakRef<gtk4::Button>,
    pub generation: Rc<Cell<u64>>,
    pub built: u64,
    pub load_id: Cell<u64>,
}

struct Snapshot {
    outputs: Vec<NiriOutput>,
    settings: ResultOf<DisplayContext>,
}

async fn load(client: NiriClient) -> ResultOf<Snapshot> {
    let mut outputs: Vec<_> = client
        .outputs()
        .await
        .map_err(|_| DisplayError::Unavailable)?
        .into_values()
        .collect();
    outputs.sort_by(|a, b| a.name.cmp(&b.name));
    tokio::task::spawn_blocking(move || Snapshot {
        settings: display_context(&outputs),
        outputs,
    })
    .await
    .map_err(|_| DisplayError::Configuration)
}

impl Panel {
    pub fn bind(self) {
        let Some(body) = self.body.upgrade() else {
            return;
        };
        let Some(refresh) = self.refresh.upgrade() else {
            return;
        };
        body.set_sensitive(false);
        if self.runtime.read_only_mode || self.runtime.niri.is_none() {
            refresh.set_sensitive(false);
            self.status(if self.runtime.read_only_mode {
                tr(
                    self.loc,
                    "只读预览，显示设置不可更改。",
                    "This is a read-only preview.",
                )
            } else {
                message(self.loc, Err(DisplayError::Unavailable))
            });
            return;
        }
        let panel = Rc::new(self);
        let p = panel.clone();
        refresh.connect_clicked(move |_| p.reload());
        for (weak, undo) in [(&panel.apply, false), (&panel.undo, true)] {
            if let Some(button) = weak.upgrade() {
                let p = panel.clone();
                button.connect_clicked(move |_| p.preview(undo));
            }
        }

        // Re-detect hotplug on return. Never discard a pending edit simply
        // because the user briefly looked at a different Studio page.
        let p = panel.clone();
        body.connect_map(move |_| {
            if !monitors_differ(&p.monitors.borrow(), &p.baseline.borrow()) {
                p.reload();
            }
        });
        if body.is_mapped() {
            panel.reload();
        }
    }

    fn current(&self) -> bool {
        self.built == self.generation.get() && self.body.upgrade().is_some()
    }

    fn status(&self, text: &str) {
        if let Some(label) = self.status.upgrade() {
            label.set_text(text);
        }
    }

    fn notify(&self, result: ResultOf<PreviewOutcome>) {
        if let Some(layer) = self.toasts.upgrade().filter(|l| l.is_mapped()) {
            let text = message(self.loc, result);
            let toast = libadwaita::Toast::builder()
                .title(text)
                .use_markup(false)
                .timeout(5)
                .build();
            layer.add_toast(toast);
        }
    }

    fn freeze(&self, text: &str) {
        self.revision.set(None);
        for weak in [&self.apply, &self.undo, &self.refresh] {
            if let Some(button) = weak.upgrade() {
                button.set_sensitive(false);
            }
        }
        if let Some(body) = self.body.upgrade() {
            body.set_sensitive(false);
        }
        self.status(text);
    }

    fn reload(self: &Rc<Self>) {
        if !self.current() || self.active.get() {
            return;
        }
        let Some(client) = self.runtime.niri.clone() else {
            return;
        };
        self.freeze(tr(self.loc, "正在检测显示器…", "Detecting displays…"));
        let id = self.load_id.get().wrapping_add(1);
        self.load_id.set(id);
        let panel = self.clone();
        self.runtime.spawn_on_main(load(client), move |result| {
            if panel.current() && id == panel.load_id.get() && !panel.active.get() {
                panel.loaded(result);
            }
        });
    }

    fn loaded(&self, result: ResultOf<Snapshot>) {
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(true);
        }
        let (outputs, settings) = match result {
            Ok(s) => (s.outputs, s.settings),
            Err(err) => (Vec::new(), Err(err)),
        };
        let selected = self
            .monitors
            .borrow()
            .get(self.selected_idx.get())
            .map(|m| m.raw.name.clone());
        let mut monitors = active_outputs(&outputs);
        if let Ok(settings) = &settings {
            for m in &mut monitors {
                if let Some(target) = settings.targets.get(&m.raw.name) {
                    m.load_policy(target);
                }
            }
        }
        let names = monitors
            .iter()
            .map(EditableMonitor::display_name)
            .collect::<Vec<_>>();
        let idx = monitors
            .iter()
            .position(|m| Some(&m.raw.name) == selected.as_ref())
            .unwrap_or(0);

        *self.peers.borrow_mut() = outputs;
        *self.baseline.borrow_mut() = monitors.clone();
        *self.monitors.borrow_mut() = monitors;
        self.selected_idx.set(idx);
        self.revision
            .set(settings.as_ref().ok().map(|s| s.revision));
        self.can_undo
            .set(settings.as_ref().is_ok_and(|s| s.can_undo));
        self.suppress.set(true);
        if let Some(dd) = self.selection.upgrade() {
            let list = gtk4::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
            dd.set_model(Some(&list));
            if !names.is_empty() {
                dd.set_selected(idx as u32);
            }
        }
        self.suppress.set(false);
        if let Some(body) = self.body.upgrade() {
            body.set_sensitive(!names.is_empty() && settings.is_ok());
            body.queue_draw();
        }
        if names.is_empty() {
            let text = tr(self.loc, "暂无可配置的显示器", "No editable displays");
            if let Some(hero) = self.hero.upgrade() {
                hero.set_text(text);
                hero.set_tooltip_text(None);
            }
            self.status(text);
        } else {
            (self.sync)();
        }
        if let Err(error) = settings {
            self.status(message(self.loc, Err(error)));
        }
    }

    fn request(&self, undo: bool) -> ResultOf<PreviewRequest> {
        let revision = self.revision.get().ok_or(DisplayError::Changed)?;
        if undo {
            if !self.can_undo.get()
                || monitors_differ(&self.monitors.borrow(), &self.baseline.borrow())
            {
                return Err(DisplayError::NoUndo);
            }
            return Ok(PreviewRequest::Undo { revision });
        }
        let edits = self
            .monitors
            .borrow()
            .iter()
            .map(EditableMonitor::edit)
            .collect::<Option<Vec<_>>>()
            .ok_or(DisplayError::Invalid)?;
        Ok(PreviewRequest::Apply { edits, revision })
    }

    fn preview(self: &Rc<Self>, undo: bool) {
        if !self.current() || self.active.get() || self.runtime.read_only_mode {
            return;
        }
        let Some(body) = self.body.upgrade().filter(|w| w.is_mapped()) else {
            return;
        };
        let Some(window) = body.root().and_downcast::<gtk4::Window>() else {
            return;
        };
        let Some(client) = self.runtime.niri.clone() else {
            return;
        };
        let request = match self.request(undo) {
            Ok(r) => r,
            Err(err) => {
                self.notify(Err(err));
                return;
            }
        };
        self.active.set(true);
        self.freeze(tr(
            self.loc,
            "正在校验配置并核对显示效果…",
            "Validating the settings and checking the display…",
        ));
        let holding = window.application().map(|a| a.hold());
        let (ready, when_ready) = oneshot::channel();
        let (vote, choice) = oneshot::channel();
        let mut job = self
            .runtime
            .tokio_rt
            .spawn(async move { preview_display(&client, request, ready, choice).await });
        let p = self.clone();
        glib::MainContext::default().spawn_local(async move {
            // Await the watchdog even if the card disappears. Dropping the
            // unsent vote is a cancellation. The application hold keeps the
            // runtime alive long enough to verify the rollback.
            let mut dialog = None;
            let result = tokio::select! {
                biased;
                done=&mut job=>done,
                ready=when_ready=>{
                    dialog=ready.ok().and_then(|started|{
                        if !p.current() || !p.body.upgrade().is_some_and(|b|b.is_mapped()){
                            return None;
                        }
                        apply_revert::present(&p.host.upgrade()?,p.loc,started,vote,undo)
                    });
                    job.await
                }
            };
            drop(dialog);
            p.active.set(false);
            if p.current() {
                p.notify(result.unwrap_or(Err(DisplayError::GuardLost)));
                p.reload();
            }
            drop(holding);
        });
    }
}

pub(super) fn message(loc: UiLocale, result: ResultOf<PreviewOutcome>) -> &'static str {
    use DisplayError::*;
    match result {
        Ok(PreviewOutcome::Saved) => tr(
            loc,
            "显示设置已保存，可以撤销。",
            "Display settings saved. You can undo this change.",
        ),
        Ok(PreviewOutcome::Undone) => tr(
            loc,
            "已恢复上次保存前的显示设置。",
            "Previous display settings restored.",
        ),
        Ok(PreviewOutcome::Reverted) => tr(
            loc,
            "未保留更改，已还原先前的布局。",
            "Changes discarded. Previous layout restored.",
        ),
        Err(Unavailable) => tr(
            loc,
            "无法读取当前显示状态，请重新检测。",
            "Unable to read the displays. Try detecting them again.",
        ),
        Err(Busy) => tr(
            loc,
            "另一项显示变更正在进行，请稍后重试。",
            "Another display change is in progress. Try again shortly.",
        ),
        Err(Changed) => tr(
            loc,
            "显示器或模式已变化，请重新选择。",
            "Displays or modes changed. Please select again.",
        ),
        Err(Invalid) => tr(
            loc,
            "显示参数无效，请检查所选模式和位置。",
            "Check the selected display mode and position.",
        ),
        Err(Unsupported) => tr(
            loc,
            "当前显示器不支持此更改。",
            "This display does not support the change.",
        ),
        Err(Configuration) => tr(
            loc,
            "显示配置未通过校验，已停止应用。",
            "Display configuration failed validation. Changes stopped.",
        ),
        Err(Conflict) => tr(
            loc,
            "配置已变化或规则冲突，已保留手动修改。",
            "Settings changed or rules conflict. Manual edits were kept.",
        ),
        Err(Storage) => tr(
            loc,
            "无法安全读写显示配置或备份，请检查文件权限。",
            "Cannot safely access display settings or backups. Check permissions.",
        ),
        Err(NoUndo) => tr(
            loc,
            "没有与当前显示器和配置匹配的备份。",
            "No backup matches the current displays and settings.",
        ),
        Err(Rejected) => tr(
            loc,
            "系统拒绝了显示请求，未保存。",
            "The display request was rejected. Nothing was saved.",
        ),
        Err(Unverified) => tr(
            loc,
            "显示效果与请求不符，未保留更改。",
            "The display did not match the request. Changes discarded.",
        ),
        Err(ExternalLayout) => tr(
            loc,
            "试用期间有其他显示设置发生变化。已保留这些修改，请重新检测显示器。",
            "Display settings changed during the preview. Those edits were kept. Detect displays again.",
        ),
        Err(RecoveryIncomplete) => tr(
            loc,
            "未能确认全部还原，请重新检测显示器并检查布局。",
            "Rollback could not be fully verified. Detect displays again and check the layout.",
        ),
        Err(GuardLost) => tr(
            loc,
            "与显示保护进程失去联系，请重新检测并核对布局。",
            "Lost contact with display protection. Detect displays again and check the layout.",
        ),
    }
}
