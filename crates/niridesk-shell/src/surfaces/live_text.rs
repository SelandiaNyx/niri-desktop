//! Purpose-limited, asynchronous reads of the live Wayland selection. This
//! module never consults SQLite. Clipboard ownership changes revoke an in-flight
//! read even when both owners offer exactly the same text MIME types.
//! A missing, confidential or slow source must never fall back to stale history.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_wayland::clipboard::{TEXT_MIME_PRIORITY, is_secret_selection};

use crate::state::SecretBytes;

pub(crate) struct Selection {
    clipboard: gdk4::Clipboard,
    changed: Rc<Cell<bool>>,
    signal: Option<glib::SignalHandlerId>,
}

impl Drop for Selection {
    fn drop(&mut self) {
        if let Some(id) = self.signal.take() {
            self.clipboard.disconnect(id);
        }
    }
}

impl Selection {
    pub fn current(&self) -> bool {
        if self.changed.get() {
            return false;
        }
        let formats = self.clipboard.formats();
        let types: Vec<_> = formats
            .mime_types()
            .into_iter()
            .map(|m| m.to_string())
            .collect();
        !is_secret_selection(&types, None)
            && TEXT_MIME_PRIORITY
                .iter()
                .any(|m| formats.contain_mime_type(m))
    }

    /// Return up to limit + 1 bytes. Consumers decide whether to reject an
    /// oversized selection (snippets) or display a truncation warning (drafts).
    pub async fn read(limit: usize) -> Option<(Self, SecretBytes)> {
        let clipboard = gdk4::Display::default()?.clipboard();
        let changed = Rc::new(Cell::new(false));
        let invalidate = Rc::clone(&changed);
        let signal = clipboard.connect_changed(move |_| invalidate.set(true));
        let guard = Self {
            clipboard,
            changed,
            signal: Some(signal),
        };
        if !guard.current() {
            return None;
        }
        let bytes = glib::future_with_timeout(Duration::from_secs(2), guard.receive(limit))
            .await
            .ok()??;
        guard.current().then_some((guard, bytes))
    }

    async fn receive(&self, limit: usize) -> Option<SecretBytes> {
        let (stream, _) = self
            .clipboard
            .read_future(TEXT_MIME_PRIORITY, glib::Priority::DEFAULT)
            .await
            .ok()?;
        let mut data = Vec::with_capacity(limit + 1);
        // Short reads are normal for a pipe. Stop only at EOF or the hard cap.
        while !self.changed.get() && data.len() <= limit {
            let block = stream
                .read_bytes_future(limit + 1 - data.len(), glib::Priority::DEFAULT)
                .await
                .ok()?;
            if block.is_empty() {
                break;
            }
            data.extend_from_slice(&block);
        }
        Some(SecretBytes::new(data))
    }
}
