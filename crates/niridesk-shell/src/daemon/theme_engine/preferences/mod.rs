//! Live shell preference writes. Adjacent edits to the same file can merge
//! until the storage worker takes the job. A reload seals earlier writes.
//! No file lookup, serialization of whole documents or waiting on GTK.

use std::sync::{Arc, Mutex, Weak};

use crate::daemon::ShellCoordinator;
use crate::state::storage::Revision;

mod appearance;
mod document;
mod language;
mod night;
pub(in crate::daemon) use night::NightTask;
pub(in crate::daemon) use language::LanguageTask;
mod patch;
mod reload;
pub(in crate::daemon) use patch::Edits;
pub(super) use reload::Desktop;
pub(in crate::daemon) use reload::Reply;

#[cfg(test)]
mod tests;

type Slot = Mutex<Option<Edits>>;

#[derive(Default)]
pub(in crate::daemon) struct Queue {
    pending: Weak<Slot>,
    pub(in crate::daemon) reload: Revision,
    pub(in crate::daemon) clock: Revision,
    applied_clock: u64,
    night: Revision,
    applied_night: u64,
    pub(in crate::daemon) system_clock: Revision,
}

impl Queue {
    /// The worker is FIFO. A later invalid or rejected task must not
    /// cancel a completed save's projection. Only a newer *successful*
    /// projection may supersede a late callback from an earlier ticket.
    fn accept_clock(&mut self, token: u64) -> bool {
        if self.applied_clock >= token {
            return false;
        }
        self.applied_clock = token;
        true
    }

    /// Merge only with the last queued operation. The worker releases the
    /// slot before any I/O. If it has taken the job, enqueue a FIFO successor.
    /// This keeps the final edit owned by the worker even if GTK exits before
    /// processing any completion callbacks.
    fn offer(&mut self, edits: Edits) -> Option<Arc<Slot>> {
        if let Some(slot) = self.pending.upgrade()
            && let Ok(mut guard) = slot.try_lock()
            && let Some(previous) = guard.as_mut()
            && previous.can_merge(&edits)
        {
            previous.merge(edits);
            return None;
        }
        let slot = Arc::new(Mutex::new(Some(edits)));
        self.pending = Arc::downgrade(&slot);
        Some(slot)
    }

    pub(super) fn barrier(&mut self) -> u64 {
        self.pending = Weak::new();
        self.reload.advance()
    }
}

impl ShellCoordinator {
    pub(in crate::daemon) fn persist_preferences(&mut self, mut edits: Edits) {
        if self.model.ephemeral || edits.is_empty() {
            return;
        }
        // Never coalesce an automatic transition with a later manual
        // choice. Only the former depends on a live schedule revision.
        edits.schedule = super::solar_scheduler::applying_revision();
        self.preferences.reload.advance();
        let Some(slot) = self.preferences.offer(edits) else {
            return;
        };
        let accepted = self.model.store.port.submit(
            document::LIMIT * 2,
            move |_| {
                let edits = slot.lock().ok().and_then(|mut guard| guard.take())
                    .ok_or_else(|| std::io::Error::other("preference slot unavailable"))?;
                document::persist(&niridesk_sys::state_root_dir(), edits)
            },
            |coord, result| {
                if matches!(result,Ok(false)) {
                    coord.borrow().storage_warning(
                        "外观已保存，部分应用未同步。请在应用主题中核对。",
                        "Appearance saved. Some apps could not update. Check Theme Sync.",
                    );
                } else if let Err(error) = result {
                    tracing::warn!(kind = ?error.kind(), "shell preference update failed");
                    coord.borrow().storage_warning(
                        "设置仅在本次会话生效。请重新载入配置后再试。",
                        "Settings applied for this session only. Reload the configuration and try again.",
                    );
                }
            },
        );
        if !accepted {
            self.storage_warning(
                "存储繁忙，本次修改仅在当前会话生效。",
                "Storage is busy. The change applies to this session only.",
            );
        }
    }
}
