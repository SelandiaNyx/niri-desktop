//! Surface 4C: Native `AI Assistant Drawer` (`Mod+A`, `namespace = "niridesk-ai"`,
//! `Layer::Overlay`, `KeyboardMode::OnDemand`).
//!
//! ## What This Module Owns
//! - [`AiDrawerSurface`] state container, `Drop` timer cleanup, and thin module facade.
//! - Coordinates cohesive submodules:
//!   - [`builder`]: Layer-Shell window setup, widget assembly, and weak-ref controller wiring
//!   - [`stream_state`]: connect/begin/delta/finish/cancel transitions & bounded latency recording
//!   - [`sync`]: model sync, session dropdown planning/diffing, anchor/animation, synthetic input
//!   - [`widgets_and_wire`]: header/dropdown/prompt builders, weak-ref key controllers, bounded
//!     reply-duration cache
//!   - [`settings_panel`]: inline endpoint/model/preset configuration drawer
//!   - [`chat_view`]: scrollable history, `33ms` live delta coalescing, code/diagnostics blocks
//!   - [`context_chips`]: clipboard, live telemetry, and off-thread zero-PII hardware diagnostics
//!
//! ## What This Module Does NOT Own
//! - HTTP SSE/NDJSON inference transport (`niridesk_sys::ai` / `backend/`).
//! - Session persistence SQLite storage (`niridesk_sys::AiSessionManager`).

mod builder;
mod chat_view;
mod context_chips;
#[cfg(test)]
mod lifecycle_tests;
mod settings_panel;
mod stream_state;
pub(crate) use stream_state::ReplyFailure;
mod sync;
#[cfg(test)]
mod tests;
mod widgets_and_wire;

use std::cell::{Cell, RefCell};
#[cfg(test)]
use std::collections::HashMap;
use std::rc::Rc;

#[cfg(test)]
use gtk4::prelude::*;
#[cfg(test)]
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AiCancelHandle;
#[cfg(test)]
use niridesk_sys::AiSessionManager;
use tokio::sync::mpsc::UnboundedSender;

use chat_view::AiChatView;
use chat_view::StreamingStateRefs;
use context_chips::{AiContextChips, LastUserPrompt};
use settings_panel::AiSettingsPanel;
pub(crate) use settings_panel::CfgFeedback;
pub(crate) use widgets_and_wire::sync_send_or_stop_button;

use crate::state::UiEvent;

/// Edge-anchored `420px` Layer-Shell AI assistant drawer with multi-turn SQLite sessions.
pub struct AiDrawerSurface {
    pub window: gtk4::ApplicationWindow,
    drawer_revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    drawer: gtk4::Box,
    title_label: gtk4::Label,
    new_chat_btn: gtk4::Button,
    delete_chat_btn: gtk4::Button,
    delete_armed: Rc<Cell<bool>>,
    delete_arm_timer: Rc<RefCell<Option<glib::SourceId>>>,
    close_btn: gtk4::Button,
    session_dropdown: gtk4::DropDown,
    session_ids: Rc<RefCell<Vec<String>>>,
    last_session_items: Rc<RefCell<Vec<(String, String)>>>,
    suppress_session_signal: Rc<Cell<bool>>,
    settings: AiSettingsPanel,
    chat: AiChatView,
    chips: AiContextChips,
    streaming: StreamingStateRefs,
    last_user_prompt: LastUserPrompt,
    prompt_view: gtk4::TextView,
    send_or_stop_btn: gtk4::Button,
    hint_label: gtk4::Label,
    connecting: Rc<Cell<bool>>,
    active_cancel: Rc<RefCell<Option<AiCancelHandle>>>,
    locale: Rc<Cell<UiLocale>>,
    pending_focus: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl Drop for AiDrawerSurface {
    fn drop(&mut self) {
        if let Some(cancel) = self.active_cancel.borrow_mut().take() {
            cancel.cancel();
        }
        if let Some(src) = self.delete_arm_timer.borrow_mut().take() {
            src.remove();
        }
    }
}
