//! Lifetime of the launcher's process rows. The worker can stop between
//! procfs entries. Query changes retire old controls even on a cache hit.
//! The display token is independent of the ProcessTarget checked at signal time.

use std::cell::{Cell, RefCell};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use gtk4::prelude::*;

use super::OmniRaySurface;
use super::power_modes::{MAX_PROC_SNAPSHOT_ITEMS, UserProcessEntry};
use super::query_engine::{OmniItem, PowerPrefix};
use crate::surfaces::{clear_box_children, clear_listbox_rows};

#[derive(Default)]
pub(super) struct ProcessResults {
    open: Cell<bool>,
    pub(super) generation: Arc<AtomicU64>,
    query: RefCell<Option<String>>,
    sampled: Cell<Option<Instant>>,
    pub(super) rows: RefCell<Vec<UserProcessEntry>>,
}

#[derive(Debug, PartialEq)]
enum Change {
    Same,
    Reuse,
    Scan(u64),
}

impl ProcessResults {
    fn advance(&self) -> u64 {
        // This counter is written only by the GTK thread. Workers read
        // it only to stop work. Cached rows and controls stay on GTK.
        let next = self
            .generation
            .load(Ordering::Relaxed)
            .wrapping_add(1)
            .max(1);
        self.generation.store(next, Ordering::Release);
        next
    }

    pub(super) fn set_open(&self, open: bool) {
        self.open.set(open);
        if !open {
            self.clear();
        }
    }

    fn clear(&self) {
        if self.query.borrow_mut().take().is_some() {
            self.advance();
            self.sampled.set(None);
            self.rows.borrow_mut().clear();
        }
    }

    fn update(&self, query: &str) -> Change {
        let changed = self.query.borrow().as_deref() != Some(query);
        let fresh = self
            .sampled
            .get()
            .is_some_and(|time| time.elapsed() < Duration::from_secs(1));
        if !changed && (fresh || self.sampled.get().is_none()) {
            // An outstanding pass for this exact query already owns the reply.
            return Change::Same;
        }
        let frame = self.advance();
        *self.query.borrow_mut() = Some(query.to_owned());
        let pid = query.trim_start_matches('!').trim().parse::<i32>().ok();
        if fresh
            && self.rows.borrow().len() < MAX_PROC_SNAPSHOT_ITEMS
            && pid.is_none_or(|id| self.rows.borrow().iter().any(|p| p.pid == id))
        {
            return Change::Reuse;
        }
        self.sampled.set(None);
        self.rows.borrow_mut().clear();
        Change::Scan(frame)
    }

    fn owns(&self, frame: u64, query: &str) -> bool {
        self.open.get()
            && frame != 0
            && self.generation.load(Ordering::Acquire) == frame
            && self.query.borrow().as_deref() == Some(query)
    }

    pub(super) fn current(&self, frame: u64, query: &str) -> bool {
        self.owns(frame, query.trim()) && self.sampled.get().is_some()
    }

    pub(super) fn publish(&self, frame: u64, query: &str, rows: Vec<UserProcessEntry>) -> bool {
        if !self.owns(frame, query) || self.sampled.get().is_some() {
            return false;
        }
        *self.rows.borrow_mut() = rows;
        self.sampled.set(Some(Instant::now()));
        true
    }

    pub(super) fn stamp(&self, items: &mut [OmniItem]) {
        let frame = self.generation.load(Ordering::Relaxed);
        for item in items {
            if let OmniItem::Process(proc) = item
                && let Some(choice) = &mut proc.target
            {
                choice.frame = frame;
            }
        }
    }
}

impl OmniRaySurface {
    pub(super) fn retire_processes(&self) {
        self.processes.clear();
        self.disarm_sigkill();
        if self
            .items
            .borrow()
            .first()
            .is_some_and(|row| matches!(row, OmniItem::Process(_)))
        {
            self.items.borrow_mut().clear();
            clear_listbox_rows(&self.listbox);
            clear_box_children(&self.preview_box);
            self.invalidate_render_cache();
        }
    }

    pub(super) fn sync_process_query(&self, prefix: PowerPrefix, query: &str) {
        if prefix != PowerPrefix::Process
            || !self.processes.open.get()
            || !self.search_entry.is_mapped()
        {
            self.retire_processes();
            return;
        }
        // An unrelated model refresh must not shorten the three-second
        // confirmation. A changed query still retires it immediately.
        if let Some(prompt) = self.pending_signal.get()
            && prompt.armed_at.elapsed() < super::SignalPrompt::TTL
            && self.processes.current(prompt.target.frame, query)
        {
            return;
        }
        match self.processes.update(query) {
            Change::Same => return,
            Change::Reuse => {}
            Change::Scan(frame) => self
                .spawn_process_prefix_scan(frame, query.trim_start_matches('!').trim().to_owned()),
        }
        // Even when only text changed and the selected PID is the same,
        // the former confirmation must not authorize this new set of rows.
        self.disarm_sigkill();
        self.invalidate_render_cache();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiration_and_full_cache_rebuild_on_demand() {
        let state = ProcessResults::default();
        state.set_open(true);
        let Change::Scan(first) = state.update("!") else {
            panic!()
        };
        let row = UserProcessEntry {
            target: None,
            pid: 300,
            name: "test".to_owned(),
            rss_kib: None,
            state: 'R',
        };
        assert!(state.publish(first, "!", vec![row.clone(); MAX_PROC_SNAPSHOT_ITEMS]));
        let Change::Scan(second) = state.update("!test") else {
            panic!()
        };
        assert!(state.rows.borrow().is_empty());
        assert!(!state.current(first, "!"));
        assert!(state.publish(second, "!test", vec![row]));
        assert_eq!(state.update("!300"), Change::Reuse);
        state
            .sampled
            .set(Instant::now().checked_sub(Duration::from_secs(2)));
        assert!(matches!(state.update("!300"), Change::Scan(_)));
        assert!(state.rows.borrow().is_empty());
    }

    #[test]
    fn pending_replies_and_selected_rows_are_retired_by_query_close_and_reopen() {
        let state = ProcessResults::default();
        state.set_open(true);
        let Change::Scan(first) = state.update("!a") else {
            panic!()
        };
        assert_eq!(state.update("!a"), Change::Same);
        let Change::Scan(second) = state.update("!ab") else {
            panic!()
        };
        assert!(!state.publish(first, "!a", Vec::new()));
        assert!(!state.publish(second, "", Vec::new()));
        assert!(state.publish(second, "!ab", Vec::new()));
        assert!(!state.publish(second, "!ab", Vec::new()));
        assert!(state.current(second, " !ab "));
        assert_eq!(state.update("!"), Change::Reuse);
        assert!(!state.current(second, "!ab"));
        let Change::Scan(pid) = state.update("!902") else {
            panic!()
        };
        state.set_open(false);
        assert!(!state.publish(pid, "!902", Vec::new()));
        state.set_open(true);
        let Change::Scan(reopened) = state.update("!902") else {
            panic!()
        };
        assert_ne!(pid, reopened);
        assert!(!state.publish(pid, "!902", Vec::new()));
        assert!(state.publish(reopened, "!902", Vec::new()));
        state.clear();
        assert!(!state.current(reopened, "!902"));
    }
}
