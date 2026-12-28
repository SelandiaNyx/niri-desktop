//! Shared action callbacks (snippet expansion/CRUD, inline image OCR, armed process signaling)
//! and Clipboard category filter / debounced row-selection preview wiring for `OmniRaySurface`.
//!
//! - **Owns**: [`OmniRayCallbacks`], [`OmniCallbackWiring`], and [`build_omniray_callbacks`]
//!   coordinating `snippet_and_ocr`, `process_signal`, and `filter_and_selection`.
//! - **Does NOT own**: Widget chrome (`ui_chrome.rs`) or keyboard/pointer controllers (`controllers.rs`).
//! - **Lifecycle invariant**: Uses weak self-slots (`self_ocr_slot`, `self_proc_sig_slot`) and
//!   `glib::WeakRef` handles across all GTK closures and timers so nothing forms strong `Rc`
//!   or parent-child reference cycles.

mod filter_and_selection;
mod process_signal;
mod snippet_and_ocr;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_ipc::{RailStyle, UiLocale};
use niridesk_sys::apps_and_store::SnippetEntry;
use niridesk_sys::db::ClipboardCategory;
use tokio::sync::mpsc::UnboundedSender;

use super::list_rendering::OmniPreviewCtx;
use super::query_engine::{BoundedIconCache, OmniItem, TextureLruCache};
use super::{
    ClipSummariesCache, ImageOcrCallback, OmniRenderKey, ProcessSignalCallback, SelectedImageBytes,
};
use crate::state::{OmniMode, UiEvent};
use filter_and_selection::{wire_clipboard_category_filters, wire_row_selection_preview};
use process_signal::build_process_signal_callback;
#[cfg(test)]
pub(super) use snippet_and_ocr::format_ocr_toast_label;
use snippet_and_ocr::{build_image_ocr_callback, build_snippet_callbacks};

pub(super) struct OmniRayCallbacks {
    pub preview_ctx_base: OmniPreviewCtx,
    pub self_ocr_slot: Rc<RefCell<Option<ImageOcrCallback>>>,
    pub self_proc_sig_slot: Rc<RefCell<Option<ProcessSignalCallback>>>,
}

/// Borrowed state & widget handles wired into [`build_omniray_callbacks`].
pub(super) struct OmniCallbackWiring<'a> {
    pub ephemeral_mode: bool,
    pub mode: &'a Rc<Cell<OmniMode>>,
    pub clip_category: &'a Rc<Cell<ClipboardCategory>>,
    pub clip_filter_buttons: &'a [gtk4::Button; 5],
    pub clip_summaries_cache: &'a ClipSummariesCache,
    pub selected_image_bytes: &'a SelectedImageBytes,
    pub ocr_busy_clip_id: &'a Rc<Cell<Option<i64>>>,
    pub ocr_gen: &'a Rc<Cell<u64>>,
    pub search_entry: &'a gtk4::Entry,
    pub listbox: &'a gtk4::ListBox,
    pub preview_box: &'a gtk4::Box,
    pub items: &'a Rc<RefCell<Vec<OmniItem>>>,
    pub locale: &'a Rc<Cell<UiLocale>>,
    pub current_rail_style: &'a Rc<Cell<RailStyle>>,
    pub snippets_cache: &'a Rc<RefCell<Option<Vec<SnippetEntry>>>>,
    pub latest_clipboard_text: &'a Rc<RefCell<Option<String>>>,
    pub pending_signal: &'a Rc<Cell<Option<super::SignalPrompt>>>,
    pub signal_timer: &'a Rc<RefCell<Option<glib::SourceId>>>,
    pub tex_cache: &'a Rc<RefCell<TextureLruCache>>,
    pub app_icon_cache: &'a Rc<RefCell<BoundedIconCache<gdk4::Texture>>>,
    pub preview_debounce_timer: &'a Rc<RefCell<Option<glib::SourceId>>>,
    pub last_render_key: &'a Rc<RefCell<Option<OmniRenderKey>>>,
    pub ui_tx: &'a UnboundedSender<UiEvent>,
}

pub(super) fn build_omniray_callbacks(w: OmniCallbackWiring<'_>) -> OmniRayCallbacks {
    let (on_snippet_copy, on_snippet_cmd) = build_snippet_callbacks(&w);
    let (self_ocr_slot, on_image_ocr) =
        build_image_ocr_callback(&w, &on_snippet_copy, &on_snippet_cmd);
    let (self_proc_sig_slot, on_process_signal) =
        build_process_signal_callback(&w, &on_snippet_copy, &on_snippet_cmd, &on_image_ocr);

    let preview_ctx_base = OmniPreviewCtx {
        current_rail_style: w.current_rail_style.get(),
        pending_signal: None,
        ocr_busy_clip_id: None,
        on_snippet_copy,
        on_snippet_cmd,
        on_process_signal,
        on_image_ocr,
    };

    wire_clipboard_category_filters(&w, &preview_ctx_base);
    wire_row_selection_preview(&w, &preview_ctx_base);

    OmniRayCallbacks {
        preview_ctx_base,
        self_ocr_slot,
        self_proc_sig_slot,
    }
}
