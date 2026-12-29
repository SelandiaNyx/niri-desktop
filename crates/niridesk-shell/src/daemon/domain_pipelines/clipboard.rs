//! Clipboard read/write completions, bounded preview requests and snippet expansion.
//! SQLite and externalized payloads are accessed only on the storage worker. Completions
//! check intent again on GTK: clearing, deleting or copying again invalidates old reads.
//! The render path holds at most one set of 500 summaries shared across filter controls.

use crate::surfaces::live_text::Selection;
use std::cell::RefCell;
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::OsdPayload;
use niridesk_sys::apps_and_store::expand_snippet_now;
use niridesk_sys::db::{MAX_CLIPBOARD_ENTRIES, StateStore, StoreError};
use niridesk_sys::text_sanitize::sanitize_single_line;
use niridesk_wayland::MAX_CLIPBOARD_BYTES;

use super::media_capture_clip::handle_app_or_clipboard_event;
use crate::daemon::ShellCoordinator;
use crate::daemon::surfaces_lifecycle::schedule_coalesced_ui_flush;
use crate::state::{BackendCommand, ClipboardIntent, OmniMode, SecretBytes, UiEvent};

const SUMMARY_COST: usize = MAX_CLIPBOARD_ENTRIES * 3072;
const SNIPPET_CLIP_LIMIT: usize = 32 * 1024;

impl ShellCoordinator {
    pub(crate) fn storage_warning(&self, zh: &'static str, en: &'static str) {
        self.present_osd(&OsdPayload::Custom {
            icon: "dialog-warning-symbolic".to_owned(),
            label: tr(self.model.locale(), zh, en).to_owned(),
            progress: None,
        });
    }

    pub(crate) fn storage_busy(&self) {
        self.storage_warning(
            "本地存储繁忙，请重试。",
            "Local storage is busy. Try again.",
        );
    }

    pub(in crate::daemon) fn record_swatch(&self, r: u8, g: u8, b: u8) -> bool {
        self.model.ephemeral
            || self.model.store.port.submit(
                0,
                move |worker| {
                    let path = niridesk_sys::default_color_swatches_json_path();
                    niridesk_sys::record_picked_color_swatch(&worker.db, Some(&path), r, g, b, 255)
                        .is_ok()
                },
                |coord, saved| {
                    if !saved {
                        coord
                            .borrow()
                            .storage_warning("无法保存取色记录。", "Could not save color history.");
                    }
                },
            )
    }

    /// Do not ingest or display a success message until the compositor confirms.
    pub(super) fn publish_text(&mut self, text: String, notice: Option<OsdPayload>) {
        self.model.paste.cancel();
        let revision = self.model.store.publish_revision.advance();
        self.enqueue_selection(
            "text/plain;charset=utf-8".to_owned(),
            SecretBytes::new(text.into_bytes()),
            ClipboardIntent::Copy { revision, notice },
        );
    }

    fn enqueue_selection(&self, mime_type: String, bytes: SecretBytes, intent: ClipboardIntent) {
        let Some(packet) = self.model.store.clipboard_budget.reserve(bytes) else {
            self.storage_warning(
                "剪贴板繁忙或内容过大。",
                "Clipboard busy or item too large.",
            );
            return;
        };
        if self
            .backend
            .cmd_tx
            .send(BackendCommand::PublishClipboard {
                mime_type,
                packet,
                intent,
            })
            .is_err()
        {
            self.storage_warning(
                "无法更新系统剪贴板。",
                "Could not update the system clipboard.",
            );
        }
    }

    /// Combine bursts. The FIFO worker may already have processed later writes by
    /// the time a reply is handled. One final read after the burst is sufficient.
    pub(super) fn refresh_clipboard(&self) {
        let store = &self.model.store;
        let revision = store.clipboard_revision.advance();
        if store.clipboard_loading.replace(true) {
            return;
        }
        let queued = store.port.submit(
            SUMMARY_COST,
            |worker| worker.db.recent_clipboard_summaries(MAX_CLIPBOARD_ENTRIES),
            move |coord, rows| {
                let mut guard = coord.borrow_mut();
                let store = &guard.model.store;
                store.clipboard_loading.set(false);
                if !store.clipboard_revision.current(revision) {
                    guard.refresh_clipboard();
                    return;
                }
                let Ok(rows) = rows else {
                    guard.storage_warning(
                        "无法读取剪贴板历史。",
                        "Could not load clipboard history.",
                    );
                    return;
                };
                guard.model.store.clipboard = Rc::new(rows);
                guard.model.omni_data_gen = guard.model.omni_data_gen.saturating_add(1);
                if guard.is_omniray_open() && guard.omniray.current_mode() == OmniMode::Clipboard {
                    guard.omniray_clip_dirty = true;
                    drop(guard);
                    schedule_coalesced_ui_flush(coord);
                }
            },
        );
        if !queued {
            store.clipboard_loading.set(false);
            self.storage_busy();
        }
    }

    pub(super) fn change_clips(
        &self,
        change: impl FnOnce(&StateStore) -> Result<bool, StoreError> + Send + 'static,
    ) -> bool {
        let store = &self.model.store;
        if !store.port.submit(
            0,
            move |worker| change(&worker.db),
            |coord, result| {
                let guard = coord.borrow();
                if !matches!(result, Ok(true)) {
                    guard.storage_warning(
                        "无法更新剪贴板历史。",
                        "Could not update clipboard history.",
                    );
                }
                guard.refresh_clipboard();
            },
        ) {
            self.storage_busy();
            return false;
        }
        store.preview_revision.advance();
        store.publish_revision.advance();
        store.clipboard_revision.advance();
        true
    }

    pub(super) fn clear_clipboard(&mut self) -> bool {
        if !self.change_clips(|db| db.clear_unpinned_clipboard().map(|_| true)) {
            return false;
        }
        // Never display cleared secrets while the write is pending. A failed mutation
        // explicitly reports the error and rehydrates the actual contents.
        self.model.paste.cancel();
        Rc::make_mut(&mut self.model.store.clipboard).retain(|row| row.pinned);
        self.model.omni_data_gen = self.model.omni_data_gen.saturating_add(1);
        self.backend.send(BackendCommand::ClearWaylandClipboard);
        self.omniray_clip_dirty = false;
        self.omniray.clear_transient_caches();
        if self.is_omniray_open() && self.omniray.current_mode() == OmniMode::Clipboard {
            self.omniray.refresh_results(&self.model);
        }
        self.idle_theme_trim_scheduled = true;
        true
    }

    pub(super) fn load_clip_preview(&self, id: i64) {
        let store = &self.model.store;
        if !self.is_omniray_open() || self.omniray.current_mode() != OmniMode::Clipboard {
            return;
        }
        let Some(row) = store.clipboard.iter().find(|row| row.id == id) else {
            return;
        };
        let size = row.payload_len;
        if size > MAX_CLIPBOARD_BYTES {
            return;
        }
        let token = store.preview_revision.advance();
        if !store.port.submit(
            size,
            move |worker| read_payload(&worker.db, id, size),
            move |coord, payload| {
                let guard = coord.borrow();
                if guard.is_omniray_open()
                    && guard.model.store.preview_revision.current(token)
                    && let Some(bytes) = payload
                {
                    guard.omniray.apply_loaded_clipboard_preview(
                        id,
                        bytes.as_bytes(),
                        &guard.model,
                    );
                }
            },
        ) {
            self.storage_busy();
        }
    }

    pub(super) fn activate_clip(&self, id: i64, mime: String, auto_paste: bool) {
        let store = &self.model.store;
        let token = store.publish_revision.advance();
        let paste_target = auto_paste.then(|| self.model.paste.request());
        let Some(row) = store
            .clipboard
            .iter()
            .find(|row| row.id == id && row.mime_type == mime)
        else {
            return;
        };
        let size = row.payload_len;
        if size > MAX_CLIPBOARD_BYTES {
            self.storage_warning("剪贴板内容过大。", "Clipboard item is too large.");
            return;
        }
        if !store.port.submit(
            size,
            move |worker| read_payload(&worker.db, id, size),
            move |coord, payload| {
                let guard = coord.borrow();
                if !guard.model.store.publish_revision.current(token) {
                    return;
                }
                let Some(bytes) = payload else {
                    guard.storage_warning("剪贴板内容已失效。", "Clipboard item is unavailable.");
                    return;
                };
                guard.enqueue_selection(mime, bytes, ClipboardIntent::Restore(paste_target));
            },
        ) {
            self.storage_busy();
        }
    }

    pub(super) fn expand_snippet(coord: &Rc<RefCell<Self>>, key: String, template: String) {
        let guard = coord.borrow();
        if !guard.is_omniray_open() || guard.model.store.snippet_expanding.replace(true) {
            return;
        }
        let token = guard.model.store.publish_revision.advance();
        let session = guard.omniray.snippet_session();
        let weak = Rc::downgrade(coord);
        glib::spawn_future_local(async move {
            let result = expand_with_current_text(template).await;
            let Some(coord) = weak.upgrade() else {
                return;
            };
            let guard = coord.borrow();
            guard.model.store.snippet_expanding.set(false);
            if !guard.model.store.publish_revision.current(token)
                || !guard.is_omniray_open()
                || guard.omniray.snippet_session() != session
            {
                return;
            }
            let Some(text) = result else {
                guard.storage_warning(
                    "无法读取当前剪贴板。请复制不超过 32 KiB 的普通文字。",
                    "Cannot read the current clipboard. Copy up to 32 KiB of plain text.",
                );
                return;
            };
            let key = sanitize_single_line(&key, 64);
            let label = format!(
                "{} ;{key}",
                tr(guard.model.locale(), "已展开并复制片段", "Copied snippet")
            );
            drop(guard);
            handle_app_or_clipboard_event(&coord, UiEvent::CopyTextAndClose { text, label });
        });
    }
}

// No history fallback. A concealed selection is not archived, so the newest
// database row can contain unrelated private text copied hours earlier.
async fn expand_with_current_text(template: String) -> Option<String> {
    let copies = template.matches("{{clipboard}}").count();
    let (lease, bytes) = if copies > 0 {
        let (lease, bytes) = Selection::read(SNIPPET_CLIP_LIMIT).await?;
        if bytes.len() > SNIPPET_CLIP_LIMIT
            || bytes.is_empty()
            || bytes.as_bytes().contains(&0)
            || template
                .len()
                .saturating_add(copies.saturating_mul(bytes.len()))
                > MAX_CLIPBOARD_BYTES
        {
            return None;
        }
        (Some(lease), Some(bytes))
    } else {
        (None, None)
    };
    let text = gio::spawn_blocking(move || {
        let clip = match &bytes {
            Some(data) => Some(std::str::from_utf8(data.as_bytes()).ok()?),
            None => None,
        };
        Some(expand_snippet_now(&template, clip))
    })
    .await
    .ok()??;
    if lease.is_some_and(|source| !source.current()) || text.len() > MAX_CLIPBOARD_BYTES {
        return None;
    }
    Some(text)
}

fn read_payload(db: &StateStore, id: i64, size: usize) -> Option<SecretBytes> {
    let bytes = SecretBytes::new(db.get_clipboard_payload(id).ok()??);
    (bytes.len() == size && size <= MAX_CLIPBOARD_BYTES).then_some(bytes)
}
