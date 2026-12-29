//! Lazy and ordered snippet reads and edits. UI callbacks only enqueue typed intents.
//! Ephemeral mode uses built-ins and never reads or mutates the real snippets file.
//! A background operation may finish after the launcher closes or the query changes.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::OsdPayload;
use niridesk_sys::apps_and_store::{
    SnippetCommand, default_snippets, edit_snippet_in, load_snippets, snippets_config_path,
};

use super::super::{OmniRaySurface, sanitize::sanitize_single_line};
use crate::state::ShellModel;

const SNIPPET_COST: usize = 256 * 1024;

impl OmniRaySurface {
    pub(crate) fn snippet_session(&self) -> (u64, glib::GString) {
        (self.anim_gen.get(), self.search_entry.text())
    }

    pub(super) fn load_snippets_if_needed(&self, model: &ShellModel) {
        if self.snippets_cache.borrow().is_some() || model.store.snippet_pending.get() {
            return;
        }
        if model.ephemeral {
            *self.snippets_cache.borrow_mut() = Some(default_snippets());
            return;
        }
        let revision = model.store.snippet_revision.advance();
        if model.store.port.submit(
            SNIPPET_COST,
            |_| load_snippets(),
            move |coord, rows| {
                let guard = coord.borrow();
                guard.model.store.snippet_pending.set(false);
                if !guard.model.store.snippet_revision.current(revision) || !guard.is_omniray_open()
                {
                    return;
                }
                *guard.omniray.snippets_cache.borrow_mut() = Some(rows);
                guard.omniray.invalidate_render_cache();
                guard.omniray.refresh_results(&guard.model);
            },
        ) {
            model.store.snippet_pending.set(true);
            *self.snippets_cache.borrow_mut() = Some(Vec::new());
        }
    }

    pub(crate) fn edit_snippet(&self, model: &ShellModel, cmd: SnippetCommand) {
        let loc = model.locale();
        if model.ephemeral {
            self.snippet_warning(tr(
                loc,
                "预览模式不保存片段。",
                "Snippets are read-only in preview.",
            ));
            return;
        }
        if model.store.snippet_pending.get() {
            self.snippet_warning(tr(
                loc,
                "片段正在更新，请稍后重试。",
                "Snippets are updating. Try again.",
            ));
            return;
        }
        let Some(expected) = self.snippets_cache.borrow().clone() else {
            self.load_snippets_if_needed(model);
            return;
        };
        let revision = model.store.snippet_revision.advance();
        let submitted = self.search_entry.text().to_string();
        let outcome = match &cmd {
            SnippetCommand::Add { key, .. } => Some((sanitize_single_line(key), true)),
            SnippetCommand::Remove { key } => Some((sanitize_single_line(key), false)),
            SnippetCommand::Undo => None,
        };
        if !model.store.port.submit(
            SNIPPET_COST,
            move |_| edit_snippet_in(&snippets_config_path(), Some(&expected), &cmd),
            move |coord, result| {
                let guard = coord.borrow();
                guard.model.store.snippet_pending.set(false);
                let loc = guard.model.locale();
                if !guard.model.store.snippet_revision.current(revision) {
                    return;
                }
                let omni = &guard.omniray;
                let Ok((updated, changed)) = result else {
                    *omni.snippets_cache.borrow_mut() = None;
                    if outcome.is_none() {
                        guard.storage_warning(
                            "没有与当前文件匹配的片段备份。",
                            "No matching snippet backup.",
                        );
                    } else {
                        guard.storage_warning(
                            "片段已更改或文件无效，未写入。",
                            "Snippet changed or file invalid. Nothing written.",
                        );
                    }
                    if guard.is_omniray_open() {
                        omni.load_snippets_if_needed(&guard.model);
                    }
                    return;
                };
                if guard.is_omniray_open() {
                    *omni.snippets_cache.borrow_mut() = Some(updated);
                    omni.invalidate_render_cache();
                    if omni.search_entry.text().as_str() == submitted
                        && submitted.trim().starts_with(';')
                    {
                        omni.search_entry.set_text(";");
                    } else {
                        omni.refresh_results(&guard.model);
                    }
                }
                let label = if let Some((key, add)) = outcome {
                    let status = match (add, changed) {
                        (true, _) => tr(loc, "已保存片段", "Saved snippet"),
                        (false, true) => tr(loc, "已删除片段", "Removed snippet"),
                        (false, false) => tr(loc, "未找到片段", "Snippet not found"),
                    };
                    format!("{status} ;{key}")
                } else {
                    tr(loc, "已撤销上次片段更改", "Last snippet edit undone").to_owned()
                };
                guard.present_osd(&OsdPayload::Custom {
                    icon: "emblem-ok-symbolic".to_owned(),
                    label,
                    progress: None,
                });
            },
        ) {
            *self.snippets_cache.borrow_mut() = None;
            self.snippet_warning(tr(
                loc,
                "本地存储繁忙，请重试。",
                "Local storage is busy. Try again.",
            ));
        } else {
            model.store.snippet_pending.set(true);
        }
    }

    fn snippet_warning(&self, message: &str) {
        let _ = self
            .ui_tx
            .send(crate::state::UiEvent::ShowOsd(OsdPayload::Custom {
                icon: "dialog-warning-symbolic".into(),
                label: message.to_owned(),
                progress: None,
            }));
    }
}
