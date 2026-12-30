//! Reviewed recorder settings and independent save, undo and refresh actions for
//! Domain 4 card `"capture-center"`.
//!
//! - **Owns**: Pure codec index mapping and [`wire_config_load_and_options`].
//! - **Does NOT own**: Widget construction (`ui_layout.rs`) or recording toggle execution.
//! - **Lifecycle safety**: Loads `screen-recorder.json` via `spawn_blocking` and downgrades every
//!   captured GTK handle — including [`crate::domains::SegmentedControl::downgrade`] — via
//!   `glib::WeakRef` so destroyed widgets are never retained by async callbacks.

use std::cell::RefCell;
use std::io::ErrorKind;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::capture::RecordingDocument;
use niridesk_sys::{RecordCodec, ScreenRecorderConfig};

use super::super::ui_layout::CaptureRecordWidgets;
use super::recorder::Controls;
use crate::domains::{DomainCoordinator, confirm_action};
use crate::runtime::StudioRuntime;

/// Map a [`RecordCodec`] to its dropdown row index in `"capture-center"`.
pub(super) const fn codec_to_index(codec: RecordCodec) -> u32 {
    match codec {
        RecordCodec::Av1 => 1,
        RecordCodec::Hevc => 2,
        RecordCodec::H264 => 3,
        RecordCodec::Auto => 0,
    }
}

/// Map a dropdown row index back to a [`RecordCodec`].
pub(super) const fn index_to_codec(index: u32) -> RecordCodec {
    match index {
        1 => RecordCodec::Av1,
        2 => RecordCodec::Hevc,
        3 => RecordCodec::H264,
        _ => RecordCodec::Auto,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Operation {
    Initial,
    Reload,
    Save,
    Undo,
}

struct Editor {
    controls: Rc<Controls>,
    config: Rc<RefCell<ScreenRecorderConfig>>,
    project: Box<dyn Fn(&ScreenRecorderConfig)>,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
}

impl Editor {
    fn connect(self: &Rc<Self>, button: &gtk4::Button, operation: Operation) {
        let editor = self.clone();
        button.connect_clicked(move |button| {
            if !button.is_mapped()
                || !button.is_sensitive()
                || editor.runtime.read_only_mode
                || editor.runtime.gallery
            {
                return;
            }
            let draft = editor.config.borrow().clone();
            let old = editor.controls.reviewed();
            if operation == Operation::Save || old.as_ref().is_none_or(|doc| doc.values() == &draft)
            {
                editor.request(operation);
                return;
            }
            // A refresh or undo will replace this draft. Never re-target a
            // delayed confirmation to another revision or a hidden page.
            let current = editor.clone();
            let weak = button.downgrade();
            let loc = editor.loc;
            let accept = if operation == Operation::Undo {
                tr(loc, "放弃修改并撤销", "Discard and undo")
            } else {
                tr(loc, "放弃修改并刷新", "Discard and reload")
            };
            confirm_action(
                Some(button),
                tr(loc, "放弃未保存的修改？", "Discard unsaved changes?"),
                tr(
                    loc,
                    "本次调整的录屏设置尚未保存。",
                    "Your changes to recording settings have not been saved.",
                ),
                accept,
                move || {
                    if let Some(button) = weak.upgrade()
                        && button.is_mapped()
                        && button.is_sensitive()
                        && let (Some(before), Some(now)) = (old, current.controls.reviewed())
                        && Rc::ptr_eq(&before, &now)
                        && *current.config.borrow() == draft
                    {
                        current.request(operation);
                    }
                },
            );
        });
    }

    fn request(self: &Rc<Self>, operation: Operation) {
        self.controls.updating();
        let reviewed = self.controls.reviewed().as_deref().cloned();
        let draft = self.config.borrow().clone();
        let done = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                tokio::task::spawn_blocking(move || match operation {
                    Operation::Initial | Operation::Reload => RecordingDocument::open_default(),
                    Operation::Undo => reviewed.ok_or(ErrorKind::NotFound)?.undo(),
                    Operation::Save => reviewed.ok_or(ErrorKind::NotFound)?.save(&draft),
                })
                .await
                .map_err(|_| ErrorKind::Other)
                .and_then(|result| result.map_err(|error| error.kind()))
            },
            move |result| done.complete(operation, result),
        );
    }

    fn complete(&self, op: Operation, result: Result<RecordingDocument, ErrorKind>) {
        let loc = self.loc;
        let message = match result {
            Ok(document) => {
                (self.project)(document.values());
                self.controls.loaded(Some(document));
                match op {
                    Operation::Initial => return,
                    Operation::Save => tr(loc, "录屏设置已保存。", "Recording settings saved."),
                    Operation::Reload => {
                        tr(loc, "已重新读取录屏设置。", "Recording settings reloaded.")
                    }
                    Operation::Undo => tr(
                        loc,
                        "已撤销上次保存的录屏设置。",
                        "Last recording settings save undone.",
                    ),
                }
            }
            Err(error) => {
                // Disable the obsolete write and launch credentials, but keep
                // the displayed choices and any active Stop action available.
                self.controls.loaded(None);
                if op == Operation::Initial {
                    return;
                }
                if error == ErrorKind::AlreadyExists {
                    tr(
                        loc,
                        "录屏设置已被修改，请刷新后重试。",
                        "Recording settings changed. Reload before retrying.",
                    )
                } else {
                    tr(
                        loc,
                        "无法核对录屏设置，请检查文件和权限后刷新。",
                        "Could not verify recording settings. Check the file and permissions, then reload.",
                    )
                }
            }
        };
        self.coord.toast(message);
    }
}

pub(super) fn wire_config_load_and_options(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    targets: Rc<super::targets::Picker>,
    controls: Rc<Controls>,
    loc: UiLocale,
) {
    let config = Rc::clone(&w.rec_cfg);
    let codec = w.rec_codec_dd.downgrade();
    let desktop = w.rec_desk_sw.downgrade();
    let mic = w.rec_mic_sw.downgrade();
    let fps = w.fps_seg.downgrade();
    let editor = Rc::new(Editor {
        controls,
        config: config.clone(),
        project: Box::new(move |loaded| {
            if let Some(dd) = codec.upgrade() {
                dd.set_selected(codec_to_index(loaded.codec));
            }
            if let Some(sw) = desktop.upgrade() {
                sw.set_active(loaded.include_desktop_audio);
            }
            if let Some(sw) = mic.upgrade() {
                sw.set_active(loaded.include_microphone);
            }
            fps.set_active(loaded.fps);
            config.replace(loaded.clone());
            targets.loaded();
        }),
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
    });
    editor.connect(&w.rec_save, Operation::Save);
    editor.connect(&w.rec_undo, Operation::Undo);
    editor.connect(&w.rec_reload, Operation::Reload);
    editor.request(Operation::Initial);

    // Bind recorder option controls to update the shared in-memory config.
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_codec_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().codec = index_to_codec(dd.selected());
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_desk_sw.connect_state_set(move |_, active| {
            cfg.borrow_mut().include_desktop_audio = active;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_mic_sw.connect_state_set(move |_, active| {
            cfg.borrow_mut().include_microphone = active;
            glib::Propagation::Proceed
        });
    }
}
