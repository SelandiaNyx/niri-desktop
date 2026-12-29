//! Single-flight job and confirmation generations for native settings
//! cards. Leaving a page revokes an outstanding review. A submitted
//! transaction keeps its own ticket until readback completes.

use std::cell::Cell;

#[derive(Default)]
pub(super) struct Gate {
    next: Cell<u64>,
    job: Cell<Option<u64>>,
    prompt: Cell<u64>,
}

impl Gate {
    pub(super) fn idle(&self) -> bool {
        self.job.get().is_none()
    }
    pub(super) fn revoke(&self) -> u64 {
        let n = self.prompt.get().wrapping_add(1);
        self.prompt.set(n);
        n
    }
    pub(super) fn allowed(&self, token: u64) -> bool {
        self.idle() && self.prompt.get() == token
    }
    pub(super) fn start(&self) -> Option<u64> {
        if !self.idle() {
            return None;
        }
        self.revoke();
        let n = self.next.get().wrapping_add(1);
        self.next.set(n);
        self.job.set(Some(n));
        Some(n)
    }
    pub(super) fn finish(&self, ticket: u64) -> bool {
        if self.job.get() != Some(ticket) {
            return false;
        }
        self.job.set(None);
        true
    }
}
