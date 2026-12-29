//! Copy explicit clipboard text into the editable draft, never into a hidden request.
//! Clipboard history is not an input source. Reject password-manager MIME hints,
//! cap the live selection at 8 KiB and abandon the read after a draft edit or unmap.

use std::cell::Cell;
use std::rc::Rc;

use crate::surfaces::live_text::Selection;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{OsdPayload, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::prompt_format::MAX_PROMPT_CHIP_CLIPBOARD_BYTES as LIMIT;
use super::{AiContextChips, QuickPromptKind, apply_prompt_to_view, build_quick_prompt_text};
use crate::state::UiEvent;

impl AiContextChips {
    pub(super) fn wire_clipboard(&self, view: &gtk4::TextView) {
        let generation = self.clip_read_gen.clone();
        view.buffer()
            .connect_changed(move |_| generation.set(generation.get().saturating_add(1)));
        let generation = self.clip_read_gen.clone();
        view.connect_unmap(move |_| generation.set(generation.get().saturating_add(1)));
        let weak = view.downgrade();
        let generation = self.clip_read_gen.clone();
        let locale = self.locale.clone();
        let tx = self.ui_tx.clone();
        self.attach_clip_btn.connect_clicked(move |_| {
            let token = generation.get().saturating_add(1);
            generation.set(token);
            read_into_draft(
                weak.clone(),
                locale.clone(),
                generation.clone(),
                token,
                None,
                Some(tx.clone()),
            );
        });
    }
}

fn draft_text(bytes: &[u8]) -> Option<(String, bool)> {
    let truncated = bytes.len() > LIMIT;
    let sample = &bytes[..bytes.len().min(LIMIT)];
    let text = match std::str::from_utf8(sample) {
        Ok(text) => text,
        Err(error) if truncated && error.error_len().is_none() => {
            std::str::from_utf8(&sample[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    let clean = niridesk_sys::text_sanitize::sanitize_multiline(text, LIMIT);
    (!clean.trim().is_empty()).then_some((clean, truncated))
}

pub(super) fn read_into_draft(
    view: glib::WeakRef<gtk4::TextView>,
    locale: Rc<Cell<UiLocale>>,
    generation: Rc<Cell<u64>>,
    token: u64,
    quick: Option<QuickPromptKind>,
    notice: Option<UnboundedSender<UiEvent>>,
) {
    glib::spawn_future_local(async move {
        let selection = Selection::read(LIMIT)
            .await
            .and_then(|(_, bytes)| draft_text(bytes.as_bytes()));
        let Some(view) = view.upgrade().filter(|_| generation.get() == token) else {
            return;
        };
        let loc = locale.get();
        let text = selection.as_ref().map(|(value, _)| value.as_str());
        if let Some(kind) = quick {
            apply_prompt_to_view(&view, &build_quick_prompt_text(kind, text, loc));
        } else if let Some(data) = text {
            view.buffer().insert_at_cursor(data);
            let _ = view.grab_focus();
        }
        if let Some(tx) = notice {
            let label = match selection {
                Some((_, false)) => return,
                Some((_, true)) => tr(
                    loc,
                    "仅插入前 8 KiB，请核对草稿。",
                    "Only the first 8 KiB was inserted. Review the draft.",
                ),
                None => tr(
                    loc,
                    "剪贴板中没有可插入的普通文字。",
                    "No plain text available to insert.",
                ),
            };
            let _ = tx.send(UiEvent::ShowOsd(OsdPayload::Custom {
                icon: "edit-paste-symbolic".to_owned(),
                label: label.to_owned(),
                progress: None,
            }));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_drops_controls_and_stops_before_split_unicode() {
        assert!(draft_text(&[0xff]).is_none());
        assert!(draft_text(b" \t").is_none());
        assert_eq!(draft_text("a\u{202e}b".as_bytes()).unwrap().0, "ab");
        let text = format!("{}界", "x".repeat(LIMIT - 1));
        assert_eq!(
            draft_text(text.as_bytes()),
            Some(("x".repeat(LIMIT - 1), true))
        );
    }
}
