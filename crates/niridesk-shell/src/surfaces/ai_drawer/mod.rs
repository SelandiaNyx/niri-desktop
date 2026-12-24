//! Surface 4C: Native `AI Assistant Drawer` (`Mod+A`, `namespace = "niridesk-ai"`,
//! `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! ## What This Module Owns
//! - [`AiDrawerSurface`]: edge-anchored `420px` Layer-Shell assistant drawer, conversation
//!   selector (`Ctrl+N` / two-step confirm delete), keyboard-first prompt entry (`Enter` sends,
//!   `Shift+Enter` newline, `Up` recall, `Ctrl+L` focus, `Esc` progressive cancel/close), and
//!   all public streaming/sync lifecycle methods consumed by `daemon/*`.
//! - Coordinates cohesive submodules:
//!   - [`settings_panel`]: inline endpoint/model/preset configuration drawer
//!   - [`chat_view`]: scrollable history, `33ms` live delta coalescing, code/diagnostics blocks
//!   - [`context_chips`]: clipboard, live telemetry, and off-thread zero-PII hardware diagnostics
//!
//! ## What This Module Does NOT Own
//! - HTTP SSE/NDJSON inference transport (`niridesk_sys::ai` / `backend/`).
//! - Session persistence SQLite storage (`niridesk_sys::AiSessionManager`).

mod chat_view;
mod context_chips;
mod settings_panel;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::{AiCancelHandle, AiConversationRow, AiSessionManager};
use tokio::sync::mpsc::UnboundedSender;

use chat_view::{AiChatView, ChatRenderParams, StreamingStateRefs, localize_default_conv_title};
use context_chips::{AiContextChips, LastUserPrompt};
use settings_panel::AiSettingsPanel;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab,
};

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

impl AiDrawerSurface {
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

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let drawer_revealer = gtk4::Revealer::new();
        drawer_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        drawer_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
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
        let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_label = gtk4::Label::new(Some(tr(loc, "AI 智能助手", "AI Assistant")));
        title_label.add_css_class("nd-section-title");
        title_label.set_hexpand(true);
        title_label.set_halign(gtk4::Align::Start);

        let new_chat_btn = gtk4::Button::with_label(tr(loc, "新建对话", "New Chat"));
        new_chat_btn.add_css_class("nd-action-btn");
        new_chat_btn.set_cursor_from_name(Some("pointer"));
        new_chat_btn.set_focus_on_click(false);
        new_chat_btn.set_tooltip_text(Some(tr(
            loc,
            "新建对话会话 (Ctrl+N)",
            "Start a new conversation (Ctrl+N)",
        )));
        {
            let tx = ui_tx.clone();
            new_chat_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::AiNewConversation);
            });
        }

        let delete_chat_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        delete_chat_btn.add_css_class("nd-icon-btn");
        delete_chat_btn.set_cursor_from_name(Some("pointer"));
        delete_chat_btn.set_focus_on_click(false);
        let delete_tip = tr(loc, "删除当前对话", "Delete current conversation");
        delete_chat_btn.set_tooltip_text(Some(delete_tip));
        delete_chat_btn.update_property(&[gtk4::accessible::Property::Label(delete_tip)]);
        {
            let tx = ui_tx.clone();
            let active_conv = Rc::clone(&streaming.active_conversation_id);
            let armed = Rc::clone(&delete_armed);
            let arm_timer = Rc::clone(&delete_arm_timer);
            let loc_ref = Rc::clone(&locale);
            delete_chat_btn.connect_clicked(move |btn| {
                let maybe_id = active_conv.borrow().clone();
                let Some(cid) = maybe_id else {
                    return;
                };
                if armed.get() {
                    let prev_timer = arm_timer.borrow_mut().take();
                    if let Some(src) = prev_timer {
                        src.remove();
                    }
                    armed.set(false);
                    btn.remove_css_class("destructive");
                    let tip = tr(loc_ref.get(), "删除当前对话", "Delete current conversation");
                    btn.set_tooltip_text(Some(tip));
                    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    let _ = tx.send(UiEvent::AiDeleteConversation(cid));
                } else {
                    let prev_timer = arm_timer.borrow_mut().take();
                    if let Some(src) = prev_timer {
                        src.remove();
                    }
                    armed.set(true);
                    btn.add_css_class("destructive");
                    let arm_tip = tr(
                        loc_ref.get(),
                        "再次点击确认删除",
                        "Click again to confirm delete",
                    );
                    btn.set_tooltip_text(Some(arm_tip));
                    btn.update_property(&[gtk4::accessible::Property::Label(arm_tip)]);

                    let btn_c = btn.clone();
                    let armed_c = Rc::clone(&armed);
                    let timer_c = Rc::clone(&arm_timer);
                    let loc_c = Rc::clone(&loc_ref);
                    let src = glib::timeout_add_local_once(Duration::from_secs(3), move || {
                        *timer_c.borrow_mut() = None;
                        armed_c.set(false);
                        btn_c.remove_css_class("destructive");
                        let tip = tr(loc_c.get(), "删除当前对话", "Delete current conversation");
                        btn_c.set_tooltip_text(Some(tip));
                        btn_c.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    });
                    *arm_timer.borrow_mut() = Some(src);
                }
            });
        }

        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("nd-icon-btn");
        close_btn.set_cursor_from_name(Some("pointer"));
        close_btn.set_focus_on_click(false);
        let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
        close_btn.set_tooltip_text(Some(close_tip));
        close_btn.update_property(&[gtk4::accessible::Property::Label(close_tip)]);
        {
            let tx = ui_tx.clone();
            close_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::AiDrawer,
                    action: SurfaceAction::Close,
                });
            });
        }

        header_row.append(&title_label);
        header_row.append(&new_chat_btn);
        header_row.append(&delete_chat_btn);
        header_row.append(&close_btn);
        drawer.append(&header_row);

        // Session Selector DropDown (ellipsized factory + search)
        let session_dropdown = gtk4::DropDown::from_strings(&[tr(loc, "新对话", "New Chat")]);
        session_dropdown.set_hexpand(true);
        session_dropdown.set_enable_search(true);
        {
            let factory = gtk4::SignalListItemFactory::new();
            factory.connect_setup(|_, obj| {
                if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
                    let lbl = gtk4::Label::new(None);
                    lbl.set_halign(gtk4::Align::Start);
                    lbl.set_xalign(0.0);
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_max_width_chars(32);
                    item.set_child(Some(&lbl));
                }
            });
            factory.connect_bind(|_, obj| {
                if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
                    && let Some(str_obj) = item.item().and_downcast::<gtk4::StringObject>()
                    && let Some(lbl) = item.child().and_downcast::<gtk4::Label>()
                {
                    lbl.set_text(&str_obj.string());
                }
            });
            session_dropdown.set_factory(Some(&factory));
        }
        {
            let sup = Rc::clone(&suppress_session_signal);
            let ids_ref = Rc::clone(&session_ids);
            let tx = ui_tx.clone();
            session_dropdown.connect_selected_notify(move |dd| {
                if sup.get() {
                    return;
                }
                let idx = dd.selected() as usize;
                let selected_cid = ids_ref.borrow().get(idx).cloned();
                if let Some(cid) = selected_cid {
                    let _ = tx.send(UiEvent::AiSelectConversation(cid));
                }
            });
        }
        drawer.append(&session_dropdown);

        // Prompt TextView created before settings panel so Save Config can return focus cleanly.
        let prompt_scroller = gtk4::ScrolledWindow::new();
        prompt_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        prompt_scroller.set_min_content_height(54);
        prompt_scroller.set_max_content_height(108);
        prompt_scroller.set_hexpand(true);

        let prompt_view = gtk4::TextView::new();
        prompt_view.add_css_class("nd-omniray-entry");
        prompt_view.set_accepts_tab(false);
        prompt_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        prompt_view.set_top_margin(8);
        prompt_view.set_bottom_margin(8);
        prompt_view.set_left_margin(10);
        prompt_view.set_right_margin(10);
        prompt_scroller.set_child(Some(&prompt_view));

        // 2. Provider Status Bar & Inline Config Expander
        let settings = AiSettingsPanel::new(model, &locale, &prompt_view, &ui_tx);
        settings.append_to(&drawer);

        // 3. Scrollable Message History
        let chat = AiChatView::new();
        drawer.append(chat.widget());

        // 4. 1-Click Context Prompt Chips & Attachment Toggle Chips
        let chips = AiContextChips::new(&locale, &prompt_view, &ui_tx);
        drawer.append(chips.widget());

        // 5. Prompt Entry + Send/Stop Button + Shortcut Hints
        let input_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let send_or_stop_btn = gtk4::Button::with_label(tr(loc, "发送", "Send"));
        send_or_stop_btn.add_css_class("nd-action-btn");
        send_or_stop_btn.set_cursor_from_name(Some("pointer"));
        send_or_stop_btn.set_valign(gtk4::Align::Fill);
        send_or_stop_btn.set_focus_on_click(false);
        sync_send_or_stop_button(&send_or_stop_btn, false, loc);

        input_row.append(&prompt_scroller);
        input_row.append(&send_or_stop_btn);
        drawer.append(&input_row);

        let hint_label = gtk4::Label::new(Some(tr(
            loc,
            "Enter 发送 · Shift+Enter 换行 · ↑ 召回上条 · Ctrl+L 聚焦 · Ctrl+N 新对话 · Esc 停止/关闭",
            "Enter Send · Shift+Enter Newline · ↑ Recall · Ctrl+L Focus · Ctrl+N New · Esc Stop/Close",
        )));
        hint_label.add_css_class("nd-caption");
        hint_label.set_halign(gtk4::Align::Start);
        drawer.append(&hint_label);

        drawer_revealer.set_child(Some(&drawer));
        outer.append(&drawer_revealer);
        window.set_child(Some(&outer));

        install_reliable_focus_grab(&window, &prompt_view, &pending_focus);

        // Shared prompt submit closure
        let submit_prompt = {
            let pv = prompt_view.clone();
            let chips_c = chips.clone();
            let conn_ref = Rc::clone(&connecting);
            let cancel_ref = Rc::clone(&active_cancel);
            let send_btn = send_or_stop_btn.clone();
            let last_prompt = Rc::clone(&last_user_prompt);
            let loc_ref = Rc::clone(&locale);
            let tx = ui_tx.clone();
            move || {
                if conn_ref.get() || cancel_ref.borrow().is_some() {
                    let _ = tx.send(UiEvent::AiCancelStream);
                    let _ = pv.grab_focus();
                    return;
                }
                let buf = pv.buffer();
                let raw = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .trim()
                    .to_string();
                let (attach_clip, attach_sys_diag, attach_hw_diag) = chips_c.selection_flags();

                let cur_loc = loc_ref.get();
                let effective_prompt = if raw.is_empty() && attach_hw_diag {
                    tr(
                        cur_loc,
                        "请分析附带的脱敏硬件与系统诊断报告，并定位潜在问题或优化建议。",
                        "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations.",
                    )
                    .to_string()
                } else if raw.is_empty() && attach_sys_diag {
                    tr(
                        cur_loc,
                        "请分析当前系统与桌面运行状态并给出优化建议。",
                        "Analyze the current desktop and hardware status and suggest optimizations.",
                    )
                    .to_string()
                } else {
                    raw
                };
                if effective_prompt.is_empty() {
                    let _ = pv.grab_focus();
                    return;
                }
                buf.set_text("");
                *last_prompt.borrow_mut() = Some((
                    effective_prompt.clone(),
                    attach_clip,
                    attach_sys_diag,
                    attach_hw_diag,
                ));
                chips_c.submit_with_context(
                    effective_prompt,
                    attach_clip,
                    attach_sys_diag,
                    attach_hw_diag,
                    &conn_ref,
                    || {
                        sync_send_or_stop_button(&send_btn, true, cur_loc);
                    },
                );
                let _ = pv.grab_focus();
            }
        };

        {
            let sp = submit_prompt.clone();
            send_or_stop_btn.connect_clicked(move |_| sp());
        }

        // Prompt view key handler (`Enter` sends outside IME preedit; `Shift+Enter` newline; `Up` recall)
        let preedit_active = Rc::new(Cell::new(false));
        {
            let pre_flag = Rc::clone(&preedit_active);
            prompt_view.connect_preedit_changed(move |_, preedit| {
                pre_flag.set(!preedit.is_empty());
            });
        }
        {
            let sp = submit_prompt;
            let pv = prompt_view.clone();
            let last_prompt_ref = Rc::clone(&last_user_prompt);
            let chips_c = chips.clone();
            let pre_flag = Rc::clone(&preedit_active);
            let prompt_keys = gtk4::EventControllerKey::new();
            prompt_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
            prompt_keys.connect_key_pressed(move |_, keyval, _, state| {
                if pre_flag.get() {
                    return glib::Propagation::Proceed;
                }
                let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);
                let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
                if (keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter) && !ctrl {
                    if shift {
                        pv.buffer().insert_at_cursor("\n");
                    } else {
                        sp();
                    }
                    return glib::Propagation::Stop;
                }
                if keyval == gdk4::Key::Up && !ctrl && !shift {
                    let buf = pv.buffer();
                    if buf.char_count() == 0 {
                        let prev = last_prompt_ref.borrow().clone();
                        if let Some((prev_txt, prev_clip, prev_diag, prev_hw)) = prev {
                            buf.set_text(&prev_txt);
                            let end = buf.end_iter();
                            buf.place_cursor(&end);
                            chips_c.apply_recall_flags(prev_clip, prev_diag, prev_hw);
                            return glib::Propagation::Stop;
                        }
                    }
                }
                glib::Propagation::Proceed
            });
            prompt_view.add_controller(prompt_keys);
        }

        let surface = Self {
            window,
            drawer_revealer,
            anim_gen: Rc::new(Cell::new(0)),
            drawer,
            title_label,
            new_chat_btn,
            delete_chat_btn,
            delete_armed,
            delete_arm_timer,
            close_btn,
            session_dropdown,
            session_ids,
            last_session_items,
            suppress_session_signal,
            settings,
            chat,
            chips,
            streaming,
            last_user_prompt,
            prompt_view,
            send_or_stop_btn,
            hint_label,
            connecting,
            active_cancel,
            locale,
            pending_focus,
            ui_tx,
        };
        surface.install_window_key_controller();
        surface.populate_config_entries_from_workspace(model);
        surface.sync_from_model(model);
        surface
    }

    fn install_window_key_controller(&self) {
        let win_c = self.window.clone();
        let pv_c = self.prompt_view.clone();
        let conn_ref = Rc::clone(&self.connecting);
        let cancel_ref = Rc::clone(&self.active_cancel);
        let tx = self.ui_tx.clone();
        // `AiSettingsPanel::set_expanded` is called via a tiny weak-less widget handle? Actually,
        // `settings` lives inside `AiDrawerSurface`; wait: let's avoid referencing `self` inside `'static`!
        // Let's check: `self.settings` exposes `escape_collapser()` returning a lightweight `'static` closure!
        let collapse_settings = self.settings.escape_collapser(&self.prompt_view);
        let win_keys = gtk4::EventControllerKey::new();
        win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        win_keys.connect_key_pressed(move |_, keyval, _, state| {
            let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);

            if keyval == gdk4::Key::Escape {
                if GtkWindowExt::focus(&win_c)
                    .is_some_and(|w| w.ancestor(gtk4::Popover::static_type()).is_some())
                {
                    return glib::Propagation::Proceed;
                }
                if collapse_settings() {
                    return glib::Propagation::Stop;
                }
                if conn_ref.get() || cancel_ref.borrow().is_some() {
                    let _ = tx.send(UiEvent::AiCancelStream);
                } else {
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::AiDrawer,
                        action: SurfaceAction::Close,
                    });
                }
                return glib::Propagation::Stop;
            }

            if ctrl && (keyval == gdk4::Key::n || keyval == gdk4::Key::N) {
                let _ = tx.send(UiEvent::AiNewConversation);
                return glib::Propagation::Stop;
            }

            if ctrl && (keyval == gdk4::Key::l || keyval == gdk4::Key::L) {
                let _ = pv_c.grab_focus();
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });
        self.window.add_controller(win_keys);
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.prompt_view, &self.pending_focus);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.drawer_revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        anchor_flyout_for_kind(&self.window, model.snapshot.rail_edge, FlyoutKind::AiDrawer);
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.drawer_revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        self.disarm_delete_confirm();
        animate_revealer_close(&self.drawer_revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub fn disarm_delete_confirm(&self) {
        self.disarm_delete_inner(true);
    }

    pub fn set_config_expanded(&self, expanded: bool) {
        self.settings.set_expanded(expanded);
    }

    pub fn active_conversation_id(&self) -> Option<String> {
        self.streaming.active_conversation_id.borrow().clone()
    }

    pub fn set_active_conversation_id(&self, conv_id: Option<String>) {
        if *self.streaming.active_conversation_id.borrow() != conv_id {
            self.disarm_delete_inner(false);
        }
        *self.streaming.active_conversation_id.borrow_mut() = conv_id;
    }

    fn disarm_delete_inner(&self, only_if_armed: bool) {
        let timer = self.delete_arm_timer.borrow_mut().take();
        if let Some(src) = timer {
            src.remove();
        }
        let was_armed = self.delete_armed.replace(false);
        if !only_if_armed || was_armed {
            self.delete_chat_btn.remove_css_class("destructive");
            let tip = tr(
                self.locale.get(),
                "删除当前对话",
                "Delete current conversation",
            );
            self.delete_chat_btn.set_tooltip_text(Some(tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(tip)]);
        }
    }

    pub fn set_connecting(&self, connecting: bool) {
        self.connecting.set(connecting);
        if connecting {
            *self.streaming.streaming_conv_id.borrow_mut() =
                self.streaming.active_conversation_id.borrow().clone();
            *self.streaming.streaming_error.borrow_mut() = None;
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.connecting.get() || self.active_cancel.borrow().is_some()
    }

    pub fn begin_stream_ui(
        &self,
        conversation_id: String,
        cancel_handle: AiCancelHandle,
        model: &ShellModel,
    ) {
        self.connecting.set(false);
        *self.active_cancel.borrow_mut() = Some(cancel_handle);
        *self.streaming.streaming_conv_id.borrow_mut() = Some(conversation_id.clone());
        self.streaming.streaming_reasoning.borrow_mut().clear();
        self.streaming.streaming_content.borrow_mut().clear();
        *self.streaming.streaming_error.borrow_mut() = None;
        self.streaming.stream_started_at.set(Some(Instant::now()));
        *self.streaming.active_conversation_id.borrow_mut() = Some(conversation_id);
        self.sync_from_model(model);
        self.chat.scroll_to_bottom();
    }

    pub fn append_stream_delta(&self, is_reasoning: bool, delta: &str, _model: &ShellModel) {
        if is_reasoning {
            self.streaming.streaming_reasoning.borrow_mut().push_str(delta);
        } else {
            self.streaming.streaming_content.borrow_mut().push_str(delta);
        }
        self.chat.schedule_live_flush(&self.streaming, &self.locale);
    }

    pub fn finish_stream_ui(&self, error: Option<String>, model: &ShellModel) {
        let stick = self.chat.is_near_bottom();
        let elapsed_ms = self
            .streaming
            .stream_started_at
            .take()
            .map(|t| t.elapsed().as_millis() as u64);
        self.connecting.set(false);
        *self.active_cancel.borrow_mut() = None;
        self.chat.clear_live_widgets();
        self.streaming.streaming_reasoning.borrow_mut().clear();
        self.streaming.streaming_content.borrow_mut().clear();
        if error.is_none() {
            if let Some(ms) = elapsed_ms
                && let Some(cid) = self.streaming.streaming_conv_id.borrow().clone()
                && let Ok(rows) = AiSessionManager::new(&model.store).load_messages(&cid)
                && let Some(last_assistant) = rows.iter().rev().find(|r| r.role == "assistant")
            {
                self.streaming
                    .reply_durations_ms
                    .borrow_mut()
                    .insert(last_assistant.id, ms);
            }
            *self.streaming.streaming_conv_id.borrow_mut() = None;
        }
        *self.streaming.streaming_error.borrow_mut() = error;
        self.sync_from_model(model);
        if stick {
            self.chat.scroll_to_bottom();
        }
    }

    pub fn cancel_active_stream(&self, model: &ShellModel) -> bool {
        let had_pending_diag = self.chips.cancel_pending_submit();
        let was_connecting = self.connecting.replace(false);
        let maybe_handle = self.active_cancel.borrow_mut().take();
        if let Some(handle) = maybe_handle {
            handle.cancel();
            self.reset_streaming_buffers_and_sync(model);
            true
        } else if was_connecting || had_pending_diag {
            self.reset_streaming_buffers_and_sync(model);
            true
        } else {
            false
        }
    }

    fn reset_streaming_buffers_and_sync(&self, model: &ShellModel) {
        self.chat.clear_live_widgets();
        self.streaming.stream_started_at.set(None);
        self.streaming.streaming_reasoning.borrow_mut().clear();
        self.streaming.streaming_content.borrow_mut().clear();
        *self.streaming.streaming_conv_id.borrow_mut() = None;
        *self.streaming.streaming_error.borrow_mut() = None;
        self.sync_from_model(model);
    }

    pub fn populate_config_entries_from_workspace(&self, model: &ShellModel) {
        self.settings.populate_from_workspace(model);
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);
        self.drawer.set_spacing(gap);
        self.drawer.set_margin_top(0);
        self.drawer.set_margin_bottom(0);
        self.drawer.set_margin_start(0);
        self.drawer.set_margin_end(0);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });

        self.window
            .set_title(Some(tr(loc, "NiriDesk AI 智能助手", "NiriDesk AI Assistant")));
        self.title_label
            .set_text(tr(loc, "AI 智能助手", "AI Assistant"));
        self.new_chat_btn
            .set_label(tr(loc, "新建对话", "New Chat"));
        self.new_chat_btn.set_tooltip_text(Some(tr(
            loc,
            "新建对话会话 (Ctrl+N)",
            "Start a new conversation (Ctrl+N)",
        )));
        if self.delete_armed.get() {
            let arm_tip = tr(loc, "再次点击确认删除", "Click again to confirm delete");
            self.delete_chat_btn.set_tooltip_text(Some(arm_tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(arm_tip)]);
        } else {
            let del_tip = tr(loc, "删除当前对话", "Delete current conversation");
            self.delete_chat_btn.set_tooltip_text(Some(del_tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(del_tip)]);
        }
        let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
        self.close_btn.set_tooltip_text(Some(close_tip));
        self.close_btn
            .update_property(&[gtk4::accessible::Property::Label(close_tip)]);

        self.settings.sync_from_model(model, loc);
        self.chips.sync_locale(loc);

        let streaming = self.is_streaming();
        sync_send_or_stop_button(&self.send_or_stop_btn, streaming, loc);
        self.hint_label.set_text(tr(
            loc,
            "Enter 发送 · Shift+Enter 换行 · ↑ 召回上条 · Ctrl+L 聚焦 · Ctrl+N 新对话 · Esc 停止/关闭",
            "Enter Send · Shift+Enter Newline · ↑ Recall · Ctrl+L Focus · Ctrl+N New · Esc Stop/Close",
        ));

        self.sync_session_dropdown(model, loc);

        let open_config = self.settings.open_expander();
        let chips_c = self.chips.clone();
        let conn_ref = Rc::clone(&self.connecting);
        let send_btn = self.send_or_stop_btn.clone();
        let last_p = Rc::clone(&self.last_user_prompt);
        let loc_ref = Rc::clone(&self.locale);
        let on_submit_prompt: Rc<dyn Fn(String, bool, bool, bool)> =
            Rc::new(move |prompt_txt, ac, ad, ahw| {
                let cur_loc = loc_ref.get();
                *last_p.borrow_mut() = Some((prompt_txt.clone(), ac, ad, ahw));
                chips_c.submit_with_context(prompt_txt, ac, ad, ahw, &conn_ref, || {
                    sync_send_or_stop_button(&send_btn, true, cur_loc);
                });
            });

        self.chat.render_messages(ChatRenderParams {
            model,
            is_streaming: self.is_streaming(),
            streaming: &self.streaming,
            last_user_prompt: &self.last_user_prompt,
            ui_tx: &self.ui_tx,
            on_open_config: open_config,
            on_submit_prompt,
        });
    }

    fn sync_session_dropdown(&self, model: &ShellModel, loc: UiLocale) {
        let mgr = AiSessionManager::new(&model.store);
        let convs: Vec<AiConversationRow> = mgr.list_conversations(None, 500).unwrap_or_default();

        self.suppress_session_signal.set(true);
        if convs.is_empty() {
            self.session_ids.borrow_mut().clear();
            let sentinel = vec![(
                String::new(),
                tr(loc, "新对话", "New Chat").to_string(),
            )];
            if *self.last_session_items.borrow() != sentinel {
                let list = gtk4::StringList::new(&[tr(loc, "新对话", "New Chat")]);
                self.session_dropdown.set_model(Some(&list));
                *self.last_session_items.borrow_mut() = sentinel;
            }
            if self.session_dropdown.selected() != 0 {
                self.session_dropdown.set_selected(0);
            }
            *self.streaming.active_conversation_id.borrow_mut() = None;
            self.disarm_delete_inner(false);
            self.delete_chat_btn.set_sensitive(false);
        } else {
            let cur_id = self.streaming.active_conversation_id.borrow().clone();
            let resolved_idx = cur_id
                .as_deref()
                .and_then(|cid| convs.iter().position(|c| c.id == cid))
                .unwrap_or(0);
            *self.streaming.active_conversation_id.borrow_mut() =
                Some(convs[resolved_idx].id.clone());

            let items: Vec<(String, String)> = convs
                .iter()
                .map(|c| (c.id.clone(), localize_default_conv_title(&c.title, loc)))
                .collect();
            let ids: Vec<String> = items.iter().map(|(id, _)| id.clone()).collect();
            *self.session_ids.borrow_mut() = ids;

            if *self.last_session_items.borrow() != items {
                let title_refs: Vec<&str> = items.iter().map(|(_, t)| t.as_str()).collect();
                let list = gtk4::StringList::new(&title_refs);
                self.session_dropdown.set_model(Some(&list));
                *self.last_session_items.borrow_mut() = items;
            }
            if self.session_dropdown.selected() != resolved_idx as u32 {
                self.session_dropdown.set_selected(resolved_idx as u32);
            }
            self.delete_chat_btn.set_sensitive(true);
        }
        self.suppress_session_signal.set(false);
    }

    pub fn handle_synthetic_key(&self, keyval: u32, model: &ShellModel) -> bool {
        if keyval == 0xff1b {
            if self.cancel_active_stream(model) {
                return false;
            }
            return true;
        }
        false
    }

    pub fn handle_synthetic_scroll(&self, dy: f64) {
        self.chat.scroll_by(dy);
    }
}

impl Drop for AiDrawerSurface {
    fn drop(&mut self) {
        if let Some(src) = self.delete_arm_timer.borrow_mut().take() {
            src.remove();
        }
    }
}

pub(crate) fn sync_send_or_stop_button(btn: &gtk4::Button, streaming: bool, loc: UiLocale) {
    if streaming {
        btn.set_label(tr(loc, "停止", "Stop"));
        btn.add_css_class("destructive");
        btn.remove_css_class("primary");
        let tip = tr(loc, "停止生成 (Esc)", "Stop generating (Esc)");
        btn.set_tooltip_text(Some(tip));
        btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    } else {
        btn.set_label(tr(loc, "发送", "Send"));
        btn.remove_css_class("destructive");
        btn.add_css_class("primary");
        let tip = tr(loc, "发送消息 (Enter)", "Send message (Enter)");
        btn.set_tooltip_text(Some(tip));
        btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    }
}
