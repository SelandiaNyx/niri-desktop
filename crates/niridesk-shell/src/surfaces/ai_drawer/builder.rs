//! Widget tree construction and Layer-Shell initialization for [`AiDrawerSurface`].
//!
//! ## What This Module Owns
//! - [`AiDrawerSurface::new`]: constructs the `niridesk-ai` Layer-Shell overlay window
//!   (`KeyboardMode::OnDemand`), edge-anchored `420px` drawer container, header/dropdown/prompt
//!   widgets, settings panel, scrollable chat view, context chips, reliable focus grab, and
//!   weak-reference keyboard/submission controllers.
//!
//! ## What This Module Does NOT Own
//! - Runtime streaming buffer transitions (`stream_state.rs`).
//! - Model/session dropdown synchronization or animation helpers (`sync.rs`).
//! - Individual header/dropdown/prompt widget internals (`widgets_and_wire.rs`).
//!
//! ## Safety & Cycle-Free Invariants
//! - Initializes the drawer with `KeyboardMode::OnDemand` so side-by-side windows remain
//!   interactive while the assistant stays visible.
//! - Runs initial `populate_config_entries_from_workspace` and `sync_from_model` before returning
//!   so widgets reflect the live model on first frame.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use tokio::sync::mpsc::UnboundedSender;

use super::AiDrawerSurface;
use super::chat_view::{AiChatView, StreamingStateRefs};
use super::context_chips::{AiContextChips, LastUserPrompt};
use super::settings_panel::AiSettingsPanel;
use super::sync::{drawer_transition_duration_ms, resolve_drawer_gap};
use super::widgets_and_wire::{
    PromptWireCtx, build_header_row, build_prompt_input_widgets, build_session_dropdown,
    install_window_key_controller, wire_prompt_submission_and_keys,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, init_layer_window, install_reliable_focus_grab,
};
use niridesk_sys::AiCancelHandle;

impl AiDrawerSurface {
    /// Build a new Layer-Shell `AiDrawerSurface` hydrated from `model`.
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "NiriDesk AI 智能助手", "NiriDesk AI Assistant")));
        // `KeyboardMode::OnDemand` lets users interact with side-by-side windows while keeping
        // the AI drawer visible for reference instead of locking global keyboard input.
        init_layer_window(
            &window,
            "niridesk-ai",
            Layer::Overlay,
            KeyboardMode::OnDemand,
        );
        anchor_flyout_for_kind(&window, model.snapshot.rail_edge, FlyoutKind::AiDrawer);

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));
        let session_ids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let last_session_items: Rc<RefCell<Vec<(String, String)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let suppress_session_signal = Rc::new(Cell::new(false));
        let delete_armed = Rc::new(Cell::new(false));
        let delete_arm_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let last_user_prompt: LastUserPrompt = Rc::new(RefCell::new(None));
        let connecting = Rc::new(Cell::new(false));
        let active_cancel: Rc<RefCell<Option<AiCancelHandle>>> = Rc::new(RefCell::new(None));
        let streaming = StreamingStateRefs {
            active_conversation_id: Rc::new(RefCell::new(None)),
            streaming_conv_id: Rc::new(RefCell::new(None)),
            streaming_reasoning: Rc::new(RefCell::new(String::new())),
            streaming_content: Rc::new(RefCell::new(String::new())),
            streaming_error: Rc::new(RefCell::new(None)),
            stream_started_at: Rc::new(Cell::new(None)),
            reply_durations_ms: Rc::new(RefCell::new(HashMap::new())),
        };

        let gap = resolve_drawer_gap(model.theme.geometry.layout_gap_px);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let drawer_revealer = gtk4::Revealer::new();
        drawer_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        drawer_revealer.set_transition_duration(drawer_transition_duration_ms(
            model.theme.reduced_motion,
        ));
        drawer_revealer.set_reveal_child(true);
        drawer_revealer.set_vexpand(true);

        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
        drawer.add_css_class("nd-ai-drawer");
        drawer.set_size_request(420, -1);
        drawer.set_vexpand(true);
        drawer.set_margin_top(0);
        drawer.set_margin_bottom(0);
        drawer.set_margin_start(0);
        drawer.set_margin_end(0);

        // 1. Header: Title + New Chat (`Ctrl+N`) + Two-step Delete + Close (`Esc`)
        let header = build_header_row(
            loc,
            &locale,
            &streaming.active_conversation_id,
            &delete_armed,
            &delete_arm_timer,
            &ui_tx,
        );
        drawer.append(&header.row);

        // Session Selector DropDown (ellipsized factory + search)
        let session_dropdown =
            build_session_dropdown(loc, &suppress_session_signal, &session_ids, &ui_tx);
        drawer.append(&session_dropdown);

        // Prompt TextView created before settings panel so Save Config can return focus cleanly.
        let prompt_widgets = build_prompt_input_widgets(loc);

        // 2. Provider Status Bar & Inline Config Expander
        let settings = AiSettingsPanel::new(model, &locale, &prompt_widgets.prompt_view, &ui_tx);
        settings.append_to(&drawer);

        // 3. Scrollable Message History
        let chat = AiChatView::new();
        drawer.append(chat.widget());

        // 4. 1-Click Context Prompt Chips & Attachment Toggle Chips
        let chips = AiContextChips::new(&locale, &prompt_widgets.prompt_view, &ui_tx);
        drawer.append(chips.widget());

        // 5. Prompt Entry + Send/Stop Button + Shortcut Hints
        drawer.append(&prompt_widgets.input_row);
        drawer.append(&prompt_widgets.hint_label);

        drawer_revealer.set_child(Some(&drawer));
        outer.append(&drawer_revealer);
        crate::surfaces::frame_clock::set_reusable_layer_child(&window, &outer);

        install_reliable_focus_grab(&window, &prompt_widgets.prompt_view, &pending_focus);
        wire_prompt_submission_and_keys(PromptWireCtx {
            prompt_view: &prompt_widgets.prompt_view,
            send_or_stop_btn: &prompt_widgets.send_or_stop_btn,
            chips: &chips,
            connecting: &connecting,
            active_cancel: &active_cancel,
            last_user_prompt: &last_user_prompt,
            locale: &locale,
            ui_tx: &ui_tx,
        });
        install_window_key_controller(
            &window,
            &prompt_widgets.prompt_view,
            &settings,
            &connecting,
            &active_cancel,
            &ui_tx,
        );

        let surface = Self {
            window,
            drawer_revealer,
            anim_gen: Rc::new(Cell::new(0)),
            drawer,
            title_label: header.title_label,
            new_chat_btn: header.new_chat_btn,
            delete_chat_btn: header.delete_chat_btn,
            delete_armed,
            delete_arm_timer,
            close_btn: header.close_btn,
            session_dropdown,
            session_ids,
            last_session_items,
            suppress_session_signal,
            settings,
            chat,
            chips,
            streaming,
            last_user_prompt,
            prompt_view: prompt_widgets.prompt_view,
            send_or_stop_btn: prompt_widgets.send_or_stop_btn,
            hint_label: prompt_widgets.hint_label,
            connecting,
            active_cancel,
            locale,
            pending_focus,
            ui_tx,
        };
        surface.populate_config_entries_from_workspace(model);
        surface.sync_from_model(model);
        surface
    }
}
