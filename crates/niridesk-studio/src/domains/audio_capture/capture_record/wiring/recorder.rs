//! Render one reviewed owner and its real completion receipt. A busy
//! chooser may be cancelled, but an uncertain stop never starts a local
//! helper. All asynchronous work uses the card's generation and weak GTK refs.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::RecordTarget;
use niridesk_sys::capture::RecordingDocument;
use tokio::sync::oneshot;

use super::super::ui_layout::CaptureRecordWidgets;
use super::sanitize::{
    format_daemon_timeout_error, format_recorder_error, format_recording_started_status,
    format_unexpected_daemon_reply, sanitize_path_display,
};
use super::session::{self, Event, Issue, Review};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

pub(super) struct Controls {
    loc: UiLocale,
    readonly: bool,
    button: glib::WeakRef<gtk4::Button>,
    install: glib::WeakRef<gtk4::Button>,
    options: glib::WeakRef<gtk4::FlowBox>,
    badge: glib::WeakRef<gtk4::Label>,
    status: glib::WeakRef<gtk4::Label>,
    save: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    reload: glib::WeakRef<gtk4::Button>,
    note: Option<glib::WeakRef<gtk4::Label>>,
    document: RefCell<Option<Rc<RecordingDocument>>>,
    loading: Cell<bool>,
    source: Cell<Option<bool>>,
    installed: Cell<Option<bool>>,
    displayed: RefCell<Review>,
    busy: Cell<bool>,
    cancel: RefCell<Option<oneshot::Sender<()>>>,
}

impl Controls {
    pub(super) fn new(w: &CaptureRecordWidgets, readonly: bool, loc: UiLocale) -> Rc<Self> {
        // Preference loading and daemon probing are independent. A launch
        // waits for both, while an existing recording can always be stopped.
        w.rec_opts.set_sensitive(false);
        Rc::new(Self {
            loc,
            readonly,
            button: w.rec_toggle_btn.downgrade(),
            install: w.rec_install_btn.downgrade(),
            options: w.rec_opts.downgrade(),
            badge: w.rec_badge.downgrade(),
            status: w.cap_status_lbl.downgrade(),
            save: w.rec_save.downgrade(),
            undo: w.rec_undo.downgrade(),
            reload: w.rec_reload.downgrade(),
            note: w.rec_note.as_ref().map(|note| note.downgrade()),
            loading: Cell::new(true),
            document: RefCell::default(),
            source: Cell::new(None),
            installed: Cell::new(None),
            displayed: RefCell::new(Review::Unknown),
            busy: Cell::new(false),
            cancel: RefCell::new(None),
        })
    }

    pub(super) fn source(&self, supported: bool) {
        self.source.set(Some(supported));
        self.render();
    }

    pub(super) fn probed(&self, installed: bool, review: Review) {
        self.installed.set(Some(installed));
        self.displayed.replace(review);
        self.render();
    }

    pub(super) fn reviewed(&self) -> Option<Rc<RecordingDocument>> {
        self.document.borrow().clone()
    }

    pub(super) fn updating(&self) {
        self.loading.set(true);
        self.render();
    }

    pub(super) fn loaded(&self, document: Option<RecordingDocument>) {
        self.document.replace(document.map(Rc::new));
        self.loading.set(false);
        self.render();
    }

    fn preferences(&self, idle: bool) -> bool {
        let available = idle && !self.readonly && !self.loading.get();
        let doc = self.reviewed();
        let valid = doc.is_some();
        let reversible = doc.as_ref().is_some_and(|doc| doc.undo_preview().is_some());
        for (control, enabled) in [
            (&self.save, available && valid),
            (&self.undo, available && reversible),
            (&self.reload, available),
        ] {
            if let Some(button) = control.upgrade() {
                button.set_sensitive(enabled);
            }
        }
        if let Some(label) = self.note.as_ref().and_then(|label| label.upgrade()) {
            let loc = self.loc;
            let text = if self.readonly {
                tr(loc, "只读预览模式", "Read-only preview")
            } else if self.loading.get() {
                tr(loc, "正在核对设置…", "Checking settings…")
            } else if !valid {
                tr(
                    loc,
                    "设置已更改或无法读取，请刷新。",
                    "Settings changed or unreadable. Reload to review.",
                )
            } else if !idle {
                tr(
                    loc,
                    "录制结束后可调整设置。",
                    "Settings can be changed after recording.",
                )
            } else {
                tr(
                    loc,
                    "开始录制也会保存设置。",
                    "Starting a recording also saves these settings.",
                )
            };
            label.set_text(text);
            label.set_tooltip_text(Some(text));
        }
        if let Some(opts) = self.options.upgrade() {
            opts.set_sensitive(available && valid && self.source.get().is_some());
        }
        available && valid
    }

    fn render(&self) {
        let Some(btn) = self.button.upgrade() else {
            return;
        };
        let review = self.displayed.borrow().clone();
        let active = review.active();
        let unknown = review == Review::Unknown;
        let loc = self.loc;
        let busy = self.busy.get();
        let cancel = self.cancel.borrow().is_some();
        let ready = self.preferences(!busy && !active);
        let Some(installed) = self.installed.get() else {
            return;
        };
        let can_start = ready && installed && self.source.get() == Some(true);
        if let Some(button) = self.install.upgrade() {
            button.set_visible(!active && !installed);
        }
        btn.set_sensitive(
            !self.readonly
                && if busy {
                    cancel
                } else {
                    active || unknown || can_start
                },
        );
        let label = if cancel {
            tr(loc, "取消选择", "Cancel selection")
        } else if busy && active {
            tr(loc, "正在保存…", "Saving…")
        } else if busy {
            tr(loc, "正在确认…", "Checking…")
        } else if unknown {
            tr(loc, "检查状态", "Check status")
        } else if active {
            tr(loc, "停止并保存", "Stop and save")
        } else if review == Review::Offline {
            tr(loc, "本地录屏", "Record locally")
        } else {
            tr(loc, "开始录屏", "Start recording")
        };
        btn.set_label(label);
        if active || cancel {
            btn.remove_css_class("nd-action-primary");
            btn.add_css_class("nd-action-danger");
        } else {
            btn.remove_css_class("nd-action-danger");
            btn.add_css_class("nd-action-primary");
        }
        if !self.readonly {
            let tip = match &review {
                Review::Offline => Some(tr(
                    loc,
                    "桌面服务未连接。录制期间请保持控制中心开启。",
                    "The desktop service is offline. Keep Studio open while recording locally.",
                )),
                Review::Unknown => Some(tr(
                    loc,
                    "先检查录屏状态。此操作不会开始录制。",
                    "Check recording status first. This action will not start a recording.",
                )),
                _ => None,
            };
            btn.set_tooltip_text(tip);
        }
        if let Some(badge) = self.badge.upgrade() {
            let (kind, text) = if active {
                (BadgeKind::Err, tr(loc, "● 录制中", "● REC"))
            } else if unknown {
                (BadgeKind::Warn, tr(loc, "待确认", "Unconfirmed"))
            } else if !installed {
                (BadgeKind::Warn, tr(loc, "缺少依赖", "Missing dependency"))
            } else {
                (BadgeKind::Ok, tr(loc, "录屏就绪", "Ready"))
            };
            set_badge_state(&badge, kind, text);
        }
    }

    fn message(&self, value: &str, path: bool) {
        if let Some(label) = self.status.upgrade() {
            if path {
                label.add_css_class("nd-user-content");
            } else {
                label.remove_css_class("nd-user-content");
            }
            label.set_text(value);
            label.set_tooltip_text(Some(value));
        }
    }

    fn complete(&self, event: Event, coord: &DomainCoordinator, directory: &RefCell<PathBuf>) {
        let loc = self.loc;
        match event {
            Event::Checked => self.message(
                tr(loc, "录屏状态已更新。", "Recording status updated."),
                false,
            ),
            Event::Started(fps) => self.message(&format_recording_started_status(fps, loc), false),
            Event::Saved(file) => {
                if let Some(parent) = file.output_path.parent() {
                    directory.replace(parent.to_path_buf());
                }
                let safe = sanitize_path_display(&file.output_path.to_string_lossy());
                self.message(&safe, true);
                coord.toast(tr(loc, "录屏已保存。", "Recording saved."));
            }
            Event::Failed(issue) => {
                let message = match issue {
                    Issue::Timeout => format_daemon_timeout_error(loc).to_owned(),
                    Issue::Unconfirmed => format_unexpected_daemon_reply(
                        tr(loc, "请检查当前状态。", "Check the current status."),
                        loc,
                    ),
                    Issue::Busy => tr(
                        loc,
                        "另一项录屏操作正在进行。",
                        "Another recording action is in progress.",
                    )
                    .into(),
                    Issue::Changed => tr(
                        loc,
                        "录屏会话已改变，请检查当前状态。",
                        "The recording session changed. Check its current status.",
                    )
                    .into(),
                    Issue::Settings => tr(
                        loc,
                        "录屏设置已改变或无法保存，请重新检查。",
                        "Recording settings changed or could not be saved. Check them again.",
                    )
                    .into(),
                    Issue::Cancelled => {
                        tr(loc, "已取消选择录制来源。", "Source selection cancelled.").into()
                    }
                    Issue::Start => format_recorder_error(
                        tr(
                            loc,
                            "请检查录制来源和保存位置。",
                            "Check the source and save location.",
                        ),
                        loc,
                    ),
                    Issue::Save => tr(
                        loc,
                        "无法确认录屏已保存，请检查目标目录。",
                        "The save could not be verified. Check the recording folder.",
                    )
                    .into(),
                };
                self.message(&message, false);
                coord.toast(&message);
            }
        }
    }
}

pub(super) fn wire_recording_toggle(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    last_capture_dir: Rc<RefCell<PathBuf>>,
    controls: Rc<Controls>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let config = w.rec_cfg.clone();
    let coord = coord.clone();
    w.rec_toggle_btn.connect_clicked(move |btn| {
        if rt.read_only_mode || !btn.is_mapped() || !btn.is_sensitive() {
            return;
        }
        if controls.busy.get() {
            if let Some(cancel) = controls.cancel.take() {
                let _ = cancel.send(());
            }
            controls.render();
            return;
        }
        let displayed = controls.displayed.borrow().clone();
        let cfg = config.borrow().clone();
        let starting = !displayed.active() && displayed != Review::Unknown;
        let picker = starting
            && matches!(
                cfg.target,
                RecordTarget::Portal | RecordTarget::FocusedWindow
            );
        let (tx, rx) = oneshot::channel();
        if picker {
            controls.cancel.replace(Some(tx));
            controls.message(
                tr(
                    loc,
                    "请在系统选择器中确认录制来源。",
                    "Confirm the source in the system chooser.",
                ),
                false,
            );
        }
        controls.busy.set(true);
        controls.render();
        let done = controls.clone();
        let notice = coord.clone();
        let directory = last_capture_dir.clone();
        let action = session::control(
            rt.socket_path.clone(),
            rt.screen_recorder.clone(),
            displayed,
            session::Selection {
                config: cfg,
                document: controls.reviewed().as_deref().cloned(),
            },
            picker.then_some(rx),
            rt.recording_shutdown.subscribe(),
        );
        coord.spawn_scoped(&rt, action, move |(review, event, document)| {
            done.cancel.replace(None);
            done.busy.set(false);
            done.displayed.replace(review);
            // Stop and status-only requests can race the initial preference
            // read. Neither can install an old document over that result.
            if starting {
                done.loaded(document);
            } else {
                done.render();
            }
            done.complete(event, &notice, &directory);
        });
    });
}
