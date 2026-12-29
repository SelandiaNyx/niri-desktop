//! Publish the Wayland selection before allowing a paste into the original Niri window.
//! Clipboard ownership and input focus are separate protocols. A flush or a timer alone
//! can confirm neither. If a check fails, leave the selection alone and send no key.
//! Niri has no atomic "inject into window ID" request. Recheck immediately before injection.

use std::time::{Duration, Instant};

use niridesk_sys::NiriClient;
use niridesk_wayland::{VirtualKeyboard, clipboard::SelectionReceipt};
use tokio::time::timeout;

use super::TelemetryState;
use crate::state::{ClipboardIntent, ClipboardPacket, PasteTarget, UiEvent};

const PASTE_DEADLINE: Duration = Duration::from_millis(450);
const RELEASE_GRACE: Duration = Duration::from_millis(35);

impl TelemetryState {
    pub(in crate::backend) fn publish_clipboard(
        &self,
        mime: String,
        packet: ClipboardPacket,
        intent: ClipboardIntent,
    ) {
        let Some(handle) = &self.clipboard_daemon else {
            let _ = self.ui_tx.send(UiEvent::ClipboardUnavailable);
            return;
        };
        // New text copies keep one budgeted copy for history until confirmed.
        // Restores (including large images) transfer ownership without a copy.
        let ui = self.ui_tx.clone();
        let (receipt, target) = match intent {
            ClipboardIntent::Copy { revision, notice } => {
                let Ok(receipt) = handle.set_tracked(mime, packet.data().to_vec()) else {
                    let _ = ui.send(UiEvent::ClipboardUnavailable);
                    return;
                };
                tokio::task::spawn_blocking(move || {
                    let event = if receipt.wait_for_confirmation(PASTE_DEADLINE) {
                        UiEvent::TextPublished {
                            revision,
                            packet: std::sync::Arc::new(packet),
                            notice,
                        }
                    } else {
                        UiEvent::ClipboardUnavailable
                    };
                    let _ = ui.send(event);
                });
                return;
            }
            ClipboardIntent::Restore(target) => {
                let Ok(receipt) = handle.set_tracked(mime, packet.into_vec()) else {
                    let _ = ui.send(UiEvent::ClipboardUnavailable);
                    return;
                };
                let Some(target) = target else {
                    tokio::task::spawn_blocking(move || {
                        if !receipt.wait_for_confirmation(PASTE_DEADLINE) {
                            let _ = ui.send(UiEvent::ClipboardUnavailable);
                        }
                    });
                    return;
                };
                (receipt, target)
            }
        };
        let Some(niri) = self
            .niri_client
            .clone()
            .filter(|_| self.allow_compositor_connect)
        else {
            let _ = self.ui_tx.send(UiEvent::AutoPasteSkipped);
            return;
        };
        tokio::spawn(async move {
            if !matches!(
                timeout(PASTE_DEADLINE, checked_paste(niri, receipt, target)).await,
                Ok(Some(()))
            ) {
                let _ = ui.send(UiEvent::AutoPasteSkipped);
            }
        });
    }

    pub(in crate::backend) fn clear_clipboard(&self) {
        if self
            .clipboard_daemon
            .as_ref()
            .is_none_or(|handle| handle.clear_clipboard().is_err())
        {
            let _ = self.ui_tx.send(UiEvent::ClipboardUnavailable);
        }
    }
}

async fn checked_paste(
    niri: NiriClient,
    receipt: SelectionReceipt,
    target: PasteTarget,
) -> Option<()> {
    let started = Instant::now();
    if !target.valid() {
        return None;
    }
    // Only prepare a keyboard here. A timed-out connect must never inject a late
    // shortcut after the async caller has abandoned its intent.
    let (receipt, mut keyboard) = tokio::task::spawn_blocking(move || {
        if !receipt.wait_for_confirmation(PASTE_DEADLINE) {
            return None;
        }
        Some((receipt, VirtualKeyboard::connect().ok()?))
    })
    .await
    .ok()??;

    // Give the just-dismissed layer one opportunity to release its exclusive focus.
    // The following FocusedWindow reply, not the end of the delay, permits the key.
    if let Some(delay) = RELEASE_GRACE.checked_sub(started.elapsed()) {
        tokio::time::sleep(delay).await;
    }
    let window = niri.focused_window().await.ok()??;
    if !target.matches(&window) || !receipt.is_current() {
        return None;
    }
    tokio::task::spawn_blocking(move || {
        if !receipt.is_current() || !target.valid() || started.elapsed() >= PASTE_DEADLINE {
            return None;
        }
        keyboard
            .inject_paste_for_app(window.app_id.as_deref())
            .ok()
            .map(|_| ())
    })
    .await
    .ok()?
}
