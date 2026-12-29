//! One non-transferable auto-paste intent for the window that opened the launcher.
//! The model owns the only strong reference. Re-entering a layer, changing focus,
//! selecting another item or closing the shell invalidates pending key injection.
//! Window titles are deliberately excluded: they change on input and need not be unique.

use niridesk_sys::{NiriLiveState, NiriWindow};
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(crate) struct PasteSession {
    owner: Option<Arc<Window>>,
}

#[derive(Debug)]
struct Window {
    id: u64,
    pid: i32,
    app: String,
}

impl Window {
    fn capture(window: &NiriWindow) -> Option<Self> {
        let app = window.app_id.as_ref()?.clone();
        let pid = window.pid.filter(|pid| *pid > 1)?;
        if app.is_empty() || !window.is_focused {
            return None;
        }
        Some(Self {
            id: window.id,
            pid,
            app,
        })
    }

    fn matches(&self, current: &NiriWindow) -> bool {
        current.is_focused
            && current.id == self.id
            && current.pid == Some(self.pid)
            && current.app_id.as_ref() == Some(&self.app)
    }
}

impl PasteSession {
    pub(crate) fn open(&mut self, live: &NiriLiveState) {
        self.owner = live
            .focused_window()
            .filter(|_| live.connected && !live.overview_open)
            .and_then(Window::capture)
            .map(Arc::new);
    }

    pub(crate) fn observe(&mut self, live: &NiriLiveState) {
        if let Some(expected) = &self.owner
            && (!live.connected
                || live.overview_open
                || !live.windows.contains_key(&expected.id)
                || live
                    .focused_window()
                    .is_some_and(|win| !expected.matches(win)))
        {
            self.cancel();
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.owner = None;
    }

    pub(crate) fn request(&self) -> PasteTarget {
        PasteTarget(self.owner.as_ref().map(Arc::downgrade).unwrap_or_default())
    }
}

#[derive(Debug)]
pub struct PasteTarget(Weak<Window>);

impl PasteTarget {
    pub(crate) fn valid(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub(crate) fn matches(&self, current: &NiriWindow) -> bool {
        self.0
            .upgrade()
            .is_some_and(|expected| expected.matches(current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_app_sibling_reused_pid_and_reopened_layer_revoke_paste() {
        let focused: NiriWindow =
            serde_json::from_str(r#"{"id":42,"pid":1234,"app_id":"editor","is_focused":true}"#)
                .unwrap();
        let mut live = NiriLiveState {
            connected: true,
            focused_window_id: Some(focused.id),
            ..Default::default()
        };
        live.windows.insert(focused.id, focused.clone());
        let mut session = PasteSession::default();
        session.open(&live);
        let ticket = session.request();
        assert!(ticket.matches(&focused));
        for other in [
            NiriWindow {
                id: 43,
                ..focused.clone()
            },
            NiriWindow {
                pid: Some(1235),
                ..focused.clone()
            },
            NiriWindow {
                app_id: None,
                ..focused.clone()
            },
            NiriWindow {
                is_focused: false,
                ..focused.clone()
            },
        ] {
            assert!(!ticket.matches(&other));
        }
        session.open(&live);
        assert!(!ticket.valid());
        let ticket = session.request();
        live.overview_open = true;
        session.observe(&live);
        assert!(!ticket.valid());
        live.overview_open = false;
        assert!(!ticket.matches(&focused));
    }
}
