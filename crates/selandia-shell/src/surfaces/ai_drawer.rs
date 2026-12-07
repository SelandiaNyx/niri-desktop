//! Surface 4C: Native `AI Assistant Drawer` (`Mod+A`, `namespace = "selandia-ai"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! Edge-anchored `420px` Layer-Shell assistant drawer wired live to `selandia_sys::ai`:
//! - Session selector + `新建对话` (`Ctrl+N`) + session delete
//! - Provider / Model status bar & inline Endpoint / Model / API-Key-Env configuration expander
//! - Scrollable multi-turn message history with fenced code extraction + Copy Code & Copy Reply buttons
//! - Quick context chips (`附带剪贴板` `Ctrl+L`, `系统状态诊断`)
//! - Keyboard-first prompt entry (`Enter` sends, `Shift+Enter` newline, `Escape` cancels in-flight stream or closes drawer).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::tr;
use selandia_ipc::{ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::{
    AiCancelHandle, AiConnectionSettings, AiConversationRow, AiMessageRow, AiProfile,
    AiProviderPreset, AiSessionManager, validate_and_classify_endpoint,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, clear_box_children, init_layer_window,
    install_reliable_focus_grab, trigger_reliable_focus_grab,
};

pub struct AiDrawerSurface {
    pub window: gtk4::ApplicationWindow,
    title_label: gtk4::Label,
    new_chat_btn: gtk4::Button,
    delete_chat_btn: gtk4::Button,
    session_dropdown: gtk4::DropDown,
    session_ids: Rc<RefCell<Vec<String>>>,
    suppress_session_signal: Rc<Cell<bool>>,
    active_conversation_id: Rc<RefCell<Option<String>>>,
    provider_status_label: gtk4::Label,
    config_toggle_btn: gtk4::Button,
    config_revealer: gtk4::Revealer,
    preset_btns: [(AiProviderPreset, gtk4::Button); 5],
    selected_preset: Rc<Cell<AiProviderPreset>>,
    endpoint_label: gtk4::Label,
    endpoint_entry: gtk4::Entry,
    model_label: gtk4::Label,
    model_entry: gtk4::Entry,
    api_env_label: gtk4::Label,
    api_env_entry: gtk4::Entry,
    save_cfg_btn: gtk4::Button,
    cfg_feedback_label: gtk4::Label,
    messages_scroller: gtk4::ScrolledWindow,
    messages_box: gtk4::Box,
    attach_clip_btn: gtk4::Button,
    diag_chip_btn: gtk4::Button,
    prompt_view: gtk4::TextView,
    send_or_stop_btn: gtk4::Button,
    hint_label: gtk4::Label,
    active_cancel: Rc<RefCell<Option<AiCancelHandle>>>,
    streaming_conv_id: Rc<RefCell<Option<String>>>,
    streaming_reasoning: Rc<RefCell<String>>,
    streaming_content: Rc<RefCell<String>>,
    streaming_error: Rc<RefCell<Option<String>>>,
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
        window.set_title(Some(tr(loc, "Selandia AI 智能助手", "Selandia AI Assistant")));
        init_layer_window(
            &window,
            "selandia-ai",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );
        anchor_flyout_for_kind(&window, model.snapshot.rail_edge, FlyoutKind::AiDrawer);

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));
        let session_ids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let suppress_session_signal = Rc::new(Cell::new(false));
        let active_conversation_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let active_cancel: Rc<RefCell<Option<AiCancelHandle>>> = Rc::new(RefCell::new(None));
        let streaming_conv_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let streaming_reasoning = Rc::new(RefCell::new(String::new()));
        let streaming_content = Rc::new(RefCell::new(String::new()));
        let streaming_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        drawer.add_css_class("nyx-ai-drawer");
        drawer.set_size_request(420, -1);
        drawer.set_vexpand(true);
        drawer.set_margin_top(16);
        drawer.set_margin_bottom(16);
        drawer.set_margin_start(16);
        drawer.set_margin_end(16);

        // ---------------------------------------------------------------------
        // 1. Header: Title + New Chat (`Ctrl+N`) + Delete Chat
        // ---------------------------------------------------------------------
        let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_label = gtk4::Label::new(Some(tr(loc, "AI 智能助手", "AI Assistant")));
        title_label.add_css_class("nyx-section-title");
        title_label.set_hexpand(true);
        title_label.set_halign(gtk4::Align::Start);

        let new_chat_btn = gtk4::Button::with_label(tr(loc, "新建对话", "New Chat"));
        new_chat_btn.add_css_class("nyx-action-btn");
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
        delete_chat_btn.add_css_class("nyx-icon-btn");
        delete_chat_btn.set_tooltip_text(Some(tr(
            loc,
            "删除当前对话",
            "Delete current conversation",
        )));
        {
            let tx = ui_tx.clone();
            let active_conv = Rc::clone(&active_conversation_id);
            delete_chat_btn.connect_clicked(move |_| {
                let maybe_id = active_conv.borrow().clone();
                if let Some(cid) = maybe_id {
                    let _ = tx.send(UiEvent::AiDeleteConversation(cid));
                }
            });
        }

        header_row.append(&title_label);
        header_row.append(&new_chat_btn);
        header_row.append(&delete_chat_btn);
        drawer.append(&header_row);

        // Session Selector DropDown
        let session_dropdown =
            gtk4::DropDown::from_strings(&[tr(loc, "新对话", "New Chat")]);
        session_dropdown.set_hexpand(true);
        {
            let sup = Rc::clone(&suppress_session_signal);
            let ids_ref = Rc::clone(&session_ids);
            let tx = ui_tx.clone();
            session_dropdown.connect_selected_notify(move |dd| {
                if sup.get() {
                    return;
                }
                let idx = dd.selected() as usize;
                if let Some(cid) = ids_ref.borrow().get(idx).cloned() {
                    let _ = tx.send(UiEvent::AiSelectConversation(cid));
                }
            });
        }
        drawer.append(&session_dropdown);

        // ---------------------------------------------------------------------
        // 2. Provider / Model Status Bar + Quick Inline Config Expander
        // ---------------------------------------------------------------------
        let status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        status_row.add_css_class("nyx-bento-card");
        let provider_status_label =
            gtk4::Label::new(Some(tr(loc, "推理服务：Ollama", "Provider: Ollama")));
        provider_status_label.add_css_class("nyx-caption");
        provider_status_label.set_hexpand(true);
        provider_status_label.set_halign(gtk4::Align::Start);
        provider_status_label.set_ellipsize(pango::EllipsizeMode::End);

        let config_toggle_btn = gtk4::Button::with_label(tr(loc, "接口配置", "Endpoint"));
        config_toggle_btn.add_css_class("nyx-chip");

        status_row.append(&provider_status_label);
        status_row.append(&config_toggle_btn);
        drawer.append(&status_row);

        let config_revealer = gtk4::Revealer::new();
        config_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        config_revealer.set_reveal_child(false);
        {
            let rev = config_revealer.clone();
            config_toggle_btn.connect_clicked(move |btn| {
                let next = !rev.reveals_child();
                rev.set_reveal_child(next);
                if next {
                    btn.add_css_class("active");
                } else {
                    btn.remove_css_class("active");
                }
            });
        }

        let cfg_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        cfg_card.add_css_class("nyx-bento-card");

        let selected_preset = Rc::new(Cell::new(AiProviderPreset::Ollama));
        let preset_flow = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let preset_btns = AiProviderPreset::ALL.map(|p| {
            let b = gtk4::Button::with_label(preset_single_lang_label(p, loc));
            b.add_css_class("nyx-chip");
            preset_flow.append(&b);
            (p, b)
        });
        cfg_card.append(&preset_flow);

        let endpoint_label = gtk4::Label::new(Some(tr(loc, "接口地址 URL", "Endpoint URL")));
        endpoint_label.add_css_class("nyx-overline");
        endpoint_label.set_halign(gtk4::Align::Start);
        let endpoint_entry = gtk4::Entry::new();
        endpoint_entry.add_css_class("nyx-omniray-entry");
        endpoint_entry.set_placeholder_text(Some(tr(
            loc,
            "输入 HTTP 或 HTTPS 接口地址…",
            "Enter HTTP(S) endpoint URL…",
        )));

        let model_label = gtk4::Label::new(Some(tr(loc, "模型标识", "Model")));
        model_label.add_css_class("nyx-overline");
        model_label.set_halign(gtk4::Align::Start);
        let model_entry = gtk4::Entry::new();
        model_entry.add_css_class("nyx-omniray-entry");
        model_entry.set_placeholder_text(Some(tr(
            loc,
            "输入推理模型名称…",
            "Enter model identifier…",
        )));

        let api_env_label = gtk4::Label::new(Some(tr(
            loc,
            "密钥环境变量名",
            "API Key Variable",
        )));
        api_env_label.add_css_class("nyx-overline");
        api_env_label.set_halign(gtk4::Align::Start);
        let api_env_entry = gtk4::Entry::new();
        api_env_entry.add_css_class("nyx-omniray-entry");
        api_env_entry.set_placeholder_text(Some(tr(
            loc,
            "本地 Ollama 可留空，云端填环境变量名…",
            "Leave empty for Ollama or enter env var name…",
        )));

        let cfg_feedback_label = gtk4::Label::new(None);
        cfg_feedback_label.add_css_class("nyx-caption");
        cfg_feedback_label.set_halign(gtk4::Align::Start);
        cfg_feedback_label.set_wrap(true);
        cfg_feedback_label.set_visible(false);

        let save_cfg_btn = gtk4::Button::with_label(tr(loc, "保存接口配置", "Save Configuration"));
        save_cfg_btn.add_css_class("nyx-action-btn");
        save_cfg_btn.add_css_class("primary");

        cfg_card.append(&endpoint_label);
        cfg_card.append(&endpoint_entry);
        cfg_card.append(&model_label);
        cfg_card.append(&model_entry);
        cfg_card.append(&api_env_label);
        cfg_card.append(&api_env_entry);
        cfg_card.append(&cfg_feedback_label);
        cfg_card.append(&save_cfg_btn);
        config_revealer.set_child(Some(&cfg_card));
        drawer.append(&config_revealer);

        // Wire preset quick-fill chips
        for (preset, btn) in &preset_btns {
            let p = *preset;
            let sel_ref = Rc::clone(&selected_preset);
            let ep_e = endpoint_entry.clone();
            let md_e = model_entry.clone();
            let env_e = api_env_entry.clone();
            let all_btns = preset_btns.clone();
            btn.connect_clicked(move |_| {
                sel_ref.set(p);
                for (op, ob) in &all_btns {
                    if *op == p {
                        ob.add_css_class("active");
                    } else {
                        ob.remove_css_class("active");
                    }
                }
                ep_e.set_text(p.default_base_url());
                if !p.default_model().is_empty() {
                    md_e.set_text(p.default_model());
                }
                env_e.set_text(p.default_api_key_env());
            });
        }

        // Wire save configuration button
        {
            let sel_ref = Rc::clone(&selected_preset);
            let ep_e = endpoint_entry.clone();
            let md_e = model_entry.clone();
            let env_e = api_env_entry.clone();
            let fb_lbl = cfg_feedback_label.clone();
            let rev = config_revealer.clone();
            let toggle_btn = config_toggle_btn.clone();
            let loc_ref = Rc::clone(&locale);
            let tx = ui_tx.clone();
            let initial_ws = Rc::new(RefCell::new(model.ai_workspace.clone()));
            save_cfg_btn.connect_clicked(move |_| {
                let cur_loc = loc_ref.get();
                let ep = ep_e.text().trim().to_string();
                let md = md_e.text().trim().to_string();
                let env_name = env_e.text().trim().to_string();

                if let Err(_err) = validate_and_classify_endpoint(&ep) {
                    fb_lbl.set_text(tr(
                        cur_loc,
                        "接口地址校验未通过：远程接口须使用 HTTPS，本地接口支持 HTTP",
                        "Invalid endpoint URL: remote hosts require HTTPS",
                    ));
                    fb_lbl.set_visible(true);
                    return;
                }
                if md.is_empty() {
                    fb_lbl.set_text(tr(
                        cur_loc,
                        "模型名称不能为空",
                        "Model identifier must not be empty",
                    ));
                    fb_lbl.set_visible(true);
                    return;
                }

                let p = sel_ref.get();
                let profile_id = preset_profile_id(p);
                let mut ws = initial_ws.borrow().clone();
                let new_settings = AiConnectionSettings {
                    provider: if p == AiProviderPreset::Ollama {
                        "ollama".to_string()
                    } else {
                        "openai-compatible".to_string()
                    },
                    endpoint: ep,
                    model: md,
                    api_key_env: env_name,
                    api_key: None,
                    system_prompt: String::new(),
                };
                if let Some(existing) = ws.profiles.iter_mut().find(|pr| pr.id == profile_id) {
                    existing.settings = new_settings;
                } else {
                    ws.profiles.push(AiProfile {
                        id: profile_id.to_string(),
                        name: preset_single_lang_label(p, UiLocale::EnUs).to_string(),
                        settings: new_settings,
                    });
                }
                ws.active_profile = profile_id.to_string();
                *initial_ws.borrow_mut() = ws.clone();

                fb_lbl.set_visible(false);
                rev.set_reveal_child(false);
                toggle_btn.remove_css_class("active");
                let _ = tx.send(UiEvent::AiSaveWorkspaceConfig(Box::new(ws)));
            });
        }

        // ---------------------------------------------------------------------
        // 3. Scrollable Message History
        // ---------------------------------------------------------------------
        let messages_scroller = gtk4::ScrolledWindow::new();
        messages_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        messages_scroller.set_vexpand(true);
        messages_scroller.set_min_content_height(260);

        let messages_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        messages_scroller.set_child(Some(&messages_box));
        drawer.append(&messages_scroller);

        // ---------------------------------------------------------------------
        // 4. Quick Context Chips (`附带剪贴板` `Ctrl+L`, `系统状态诊断`)
        // ---------------------------------------------------------------------
        let chips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let attach_clip_btn = gtk4::Button::with_label(tr(
            loc,
            "附带剪贴板 (Ctrl+L)",
            "Attach Clipboard (Ctrl+L)",
        ));
        attach_clip_btn.add_css_class("nyx-chip");
        {
            attach_clip_btn.connect_clicked(|btn| {
                if btn.has_css_class("active") {
                    btn.remove_css_class("active");
                } else {
                    btn.add_css_class("active");
                }
            });
        }

        let diag_chip_btn =
            gtk4::Button::with_label(tr(loc, "系统状态诊断", "System Diagnostics"));
        diag_chip_btn.add_css_class("nyx-chip");
        {
            diag_chip_btn.connect_clicked(|btn| {
                if btn.has_css_class("active") {
                    btn.remove_css_class("active");
                } else {
                    btn.add_css_class("active");
                }
            });
        }

        chips_row.append(&attach_clip_btn);
        chips_row.append(&diag_chip_btn);
        drawer.append(&chips_row);

        // ---------------------------------------------------------------------
        // 5. Prompt Entry (`Enter` sends, `Shift+Enter` newline, `Esc` cancels/closes)
        // ---------------------------------------------------------------------
        let input_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let prompt_scroller = gtk4::ScrolledWindow::new();
        prompt_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        prompt_scroller.set_min_content_height(54);
        prompt_scroller.set_max_content_height(108);
        prompt_scroller.set_hexpand(true);

        let prompt_view = gtk4::TextView::new();
        prompt_view.add_css_class("nyx-omniray-entry");
        prompt_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        prompt_view.set_top_margin(8);
        prompt_view.set_bottom_margin(8);
        prompt_view.set_left_margin(10);
        prompt_view.set_right_margin(10);
        prompt_scroller.set_child(Some(&prompt_view));

        let send_or_stop_btn = gtk4::Button::with_label(tr(loc, "发送", "Send"));
        send_or_stop_btn.add_css_class("nyx-action-btn");
        send_or_stop_btn.add_css_class("primary");
        send_or_stop_btn.set_valign(gtk4::Align::Fill);

        input_row.append(&prompt_scroller);
        input_row.append(&send_or_stop_btn);
        drawer.append(&input_row);

        let hint_label = gtk4::Label::new(Some(tr(
            loc,
            "Enter 发送 · Shift+Enter 换行 · Ctrl+N 新对话 · Esc 停止或关闭",
            "Enter Send · Shift+Enter Newline · Ctrl+N New · Esc Stop/Close",
        )));
        hint_label.add_css_class("nyx-caption");
        hint_label.set_halign(gtk4::Align::Start);
        drawer.append(&hint_label);

        outer.append(&drawer);
        window.set_child(Some(&outer));

        install_reliable_focus_grab(&window, &prompt_view, &pending_focus);

        // Shared prompt submit closure
        let submit_prompt = {
            let pv = prompt_view.clone();
            let clip_btn = attach_clip_btn.clone();
            let diag_btn = diag_chip_btn.clone();
            let cancel_ref = Rc::clone(&active_cancel);
            let loc_ref = Rc::clone(&locale);
            let tx = ui_tx.clone();
            move || {
                if cancel_ref.borrow().is_some() {
                    let _ = tx.send(UiEvent::AiCancelStream);
                    return;
                }
                let buf = pv.buffer();
                let raw = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .trim()
                    .to_string();
                let attach_clip = clip_btn.has_css_class("active");
                let attach_diag = diag_btn.has_css_class("active");

                let effective_prompt = if raw.is_empty() && attach_diag {
                    tr(
                        loc_ref.get(),
                        "请分析当前系统与桌面运行状态并给出优化建议。",
                        "Analyze the current desktop and hardware status and suggest optimizations.",
                    )
                    .to_string()
                } else {
                    raw
                };
                if effective_prompt.is_empty() {
                    return;
                }
                buf.set_text("");
                clip_btn.remove_css_class("active");
                diag_btn.remove_css_class("active");
                let _ = tx.send(UiEvent::AiSubmitPrompt {
                    prompt: effective_prompt,
                    attach_clipboard: attach_clip,
                    attach_diagnostics: attach_diag,
                });
            }
        };

        {
            let sp = submit_prompt.clone();
            send_or_stop_btn.connect_clicked(move |_| sp());
        }

        // Prompt view key handler (`Enter` sends, `Shift+Enter` inserts newline)
        {
            let sp = submit_prompt;
            let pv = prompt_view.clone();
            let prompt_keys = gtk4::EventControllerKey::new();
            prompt_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
            prompt_keys.connect_key_pressed(move |_, keyval, _, state| {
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
                glib::Propagation::Proceed
            });
            prompt_view.add_controller(prompt_keys);
        }

        // Window-level Capture keyboard controller (`Escape`, `Ctrl+N`, `Ctrl+L`)
        {
            let cancel_ref = Rc::clone(&active_cancel);
            let clip_btn = attach_clip_btn.clone();
            let tx = ui_tx.clone();
            let win_keys = gtk4::EventControllerKey::new();
            win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
            win_keys.connect_key_pressed(move |_, keyval, _, state| {
                let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);

                if keyval == gdk4::Key::Escape {
                    if cancel_ref.borrow().is_some() {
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
                    if clip_btn.has_css_class("active") {
                        clip_btn.remove_css_class("active");
                    } else {
                        clip_btn.add_css_class("active");
                    }
                    return glib::Propagation::Stop;
                }

                glib::Propagation::Proceed
            });
            window.add_controller(win_keys);
        }

        let surface = Self {
            window,
            title_label,
            new_chat_btn,
            delete_chat_btn,
            session_dropdown,
            session_ids,
            suppress_session_signal,
            active_conversation_id,
            provider_status_label,
            config_toggle_btn,
            config_revealer,
            preset_btns,
            selected_preset,
            endpoint_label,
            endpoint_entry,
            model_label,
            model_entry,
            api_env_label,
            api_env_entry,
            save_cfg_btn,
            cfg_feedback_label,
            messages_scroller,
            messages_box,
            attach_clip_btn,
            diag_chip_btn,
            prompt_view,
            send_or_stop_btn,
            hint_label,
            active_cancel,
            streaming_conv_id,
            streaming_reasoning,
            streaming_content,
            streaming_error,
            locale,
            pending_focus,
            ui_tx,
        };
        surface.populate_config_entries_from_workspace(model);
        surface.sync_from_model(model);
        surface
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.prompt_view, &self.pending_focus);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        anchor_flyout_for_kind(&self.window, model.snapshot.rail_edge, FlyoutKind::AiDrawer);
    }

    pub fn set_config_expanded(&self, expanded: bool) {
        self.config_revealer.set_reveal_child(expanded);
        if expanded {
            self.config_toggle_btn.add_css_class("active");
        } else {
            self.config_toggle_btn.remove_css_class("active");
        }
    }

    pub fn active_conversation_id(&self) -> Option<String> {
        self.active_conversation_id.borrow().clone()
    }

    pub fn set_active_conversation_id(&self, conv_id: Option<String>) {
        *self.active_conversation_id.borrow_mut() = conv_id;
    }

    pub fn is_streaming(&self) -> bool {
        self.active_cancel.borrow().is_some()
    }

    pub fn begin_stream_ui(
        &self,
        conversation_id: String,
        cancel_handle: AiCancelHandle,
        model: &ShellModel,
    ) {
        *self.active_cancel.borrow_mut() = Some(cancel_handle);
        *self.streaming_conv_id.borrow_mut() = Some(conversation_id.clone());
        self.streaming_reasoning.borrow_mut().clear();
        self.streaming_content.borrow_mut().clear();
        *self.streaming_error.borrow_mut() = None;
        *self.active_conversation_id.borrow_mut() = Some(conversation_id);
        self.sync_from_model(model);
    }

    pub fn append_stream_delta(&self, is_reasoning: bool, delta: &str, model: &ShellModel) {
        if is_reasoning {
            self.streaming_reasoning.borrow_mut().push_str(delta);
        } else {
            self.streaming_content.borrow_mut().push_str(delta);
        }
        self.render_messages(model);
        self.scroll_to_bottom();
    }

    pub fn finish_stream_ui(&self, error: Option<String>, model: &ShellModel) {
        *self.active_cancel.borrow_mut() = None;
        self.streaming_reasoning.borrow_mut().clear();
        self.streaming_content.borrow_mut().clear();
        if error.is_none() {
            *self.streaming_conv_id.borrow_mut() = None;
        }
        *self.streaming_error.borrow_mut() = error;
        self.sync_from_model(model);
        self.scroll_to_bottom();
    }

    pub fn cancel_active_stream(&self, model: &ShellModel) -> bool {
        let maybe_handle = self.active_cancel.borrow_mut().take();
        if let Some(handle) = maybe_handle {
            handle.cancel();
            self.streaming_reasoning.borrow_mut().clear();
            self.streaming_content.borrow_mut().clear();
            *self.streaming_conv_id.borrow_mut() = None;
            *self.streaming_error.borrow_mut() = None;
            self.sync_from_model(model);
            true
        } else {
            false
        }
    }

    pub fn populate_config_entries_from_workspace(&self, model: &ShellModel) {
        if let Some(profile) = model.ai_workspace.active_profile_entry() {
            let preset = profile.settings.inferred_preset();
            self.selected_preset.set(preset);
            for (p, b) in &self.preset_btns {
                if *p == preset {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            self.endpoint_entry.set_text(&profile.settings.endpoint);
            self.model_entry.set_text(&profile.settings.model);
            self.api_env_entry.set_text(&profile.settings.api_key_env);
        }
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);

        self.window
            .set_title(Some(tr(loc, "Selandia AI 智能助手", "Selandia AI Assistant")));
        self.title_label
            .set_text(tr(loc, "AI 智能助手", "AI Assistant"));
        self.new_chat_btn
            .set_label(tr(loc, "新建对话", "New Chat"));
        self.new_chat_btn.set_tooltip_text(Some(tr(
            loc,
            "新建对话会话 (Ctrl+N)",
            "Start a new conversation (Ctrl+N)",
        )));
        self.delete_chat_btn.set_tooltip_text(Some(tr(
            loc,
            "删除当前对话",
            "Delete current conversation",
        )));
        self.config_toggle_btn
            .set_label(tr(loc, "接口配置", "Endpoint"));

        for (p, b) in &self.preset_btns {
            b.set_label(preset_single_lang_label(*p, loc));
        }
        self.endpoint_label
            .set_text(tr(loc, "接口地址 URL", "Endpoint URL"));
        self.endpoint_entry.set_placeholder_text(Some(tr(
            loc,
            "输入 HTTP 或 HTTPS 接口地址…",
            "Enter HTTP(S) endpoint URL…",
        )));
        self.model_label
            .set_text(tr(loc, "模型标识", "Model"));
        self.model_entry.set_placeholder_text(Some(tr(
            loc,
            "输入推理模型名称…",
            "Enter model identifier…",
        )));
        self.api_env_label
            .set_text(tr(loc, "密钥环境变量名", "API Key Variable"));
        self.api_env_entry.set_placeholder_text(Some(tr(
            loc,
            "本地 Ollama 可留空，云端填环境变量名…",
            "Leave empty for Ollama or enter env var name…",
        )));
        self.save_cfg_btn
            .set_label(tr(loc, "保存接口配置", "Save Configuration"));
        self.cfg_feedback_label.set_visible(false);

        self.attach_clip_btn.set_label(tr(
            loc,
            "附带剪贴板 (Ctrl+L)",
            "Attach Clipboard (Ctrl+L)",
        ));
        self.diag_chip_btn
            .set_label(tr(loc, "系统状态诊断", "System Diagnostics"));

        let streaming = self.is_streaming();
        if streaming {
            self.send_or_stop_btn
                .set_label(tr(loc, "停止", "Stop"));
            self.send_or_stop_btn.add_css_class("destructive");
            self.send_or_stop_btn.remove_css_class("primary");
        } else {
            self.send_or_stop_btn
                .set_label(tr(loc, "发送", "Send"));
            self.send_or_stop_btn.remove_css_class("destructive");
            self.send_or_stop_btn.add_css_class("primary");
        }
        self.hint_label.set_text(tr(
            loc,
            "Enter 发送 · Shift+Enter 换行 · Ctrl+N 新对话 · Esc 停止或关闭",
            "Enter Send · Shift+Enter Newline · Ctrl+N New · Esc Stop/Close",
        ));

        // Provider status bar (pure single-language provider name!)
        if let Some(profile) = model.ai_workspace.active_profile_entry() {
            let preset = profile.settings.inferred_preset();
            let pname = preset_single_lang_label(preset, loc);
            if loc.is_zh() {
                self.provider_status_label
                    .set_text(&format!("当前推理服务：{pname}"));
            } else {
                self.provider_status_label
                    .set_text(&format!(
                        "Provider: {pname} · {}",
                        if profile.settings.model.is_empty() {
                            "default"
                        } else {
                            &profile.settings.model
                        }
                    ));
            }
        }

        // Session list synchronization
        let mgr = AiSessionManager::new(&model.store);
        let convs: Vec<AiConversationRow> = mgr.list_conversations(None, 40).unwrap_or_default();

        self.suppress_session_signal.set(true);
        if convs.is_empty() {
            self.session_ids.borrow_mut().clear();
            let list = gtk4::StringList::new(&[tr(loc, "新对话", "New Chat")]);
            self.session_dropdown.set_model(Some(&list));
            self.session_dropdown.set_selected(0);
            *self.active_conversation_id.borrow_mut() = None;
            self.delete_chat_btn.set_sensitive(false);
        } else {
            let cur_id = self.active_conversation_id.borrow().clone();
            let resolved_idx = cur_id
                .as_deref()
                .and_then(|cid| convs.iter().position(|c| c.id == cid))
                .unwrap_or(0);
            *self.active_conversation_id.borrow_mut() = Some(convs[resolved_idx].id.clone());

            let ids: Vec<String> = convs.iter().map(|c| c.id.clone()).collect();
            let titles_owned: Vec<String> = convs
                .iter()
                .map(|c| localize_default_conv_title(&c.title, loc))
                .collect();
            let title_refs: Vec<&str> = titles_owned.iter().map(String::as_str).collect();
            *self.session_ids.borrow_mut() = ids;

            let list = gtk4::StringList::new(&title_refs);
            self.session_dropdown.set_model(Some(&list));
            self.session_dropdown.set_selected(resolved_idx as u32);
            self.delete_chat_btn.set_sensitive(true);
        }
        self.suppress_session_signal.set(false);

        self.render_messages(model);
    }

    fn render_messages(&self, model: &ShellModel) {
        let loc = model.locale();
        clear_box_children(&self.messages_box);

        let mgr = AiSessionManager::new(&model.store);
        let rows: Vec<AiMessageRow> = self
            .active_conversation_id
            .borrow()
            .as_deref()
            .and_then(|cid| mgr.load_messages(cid).ok())
            .unwrap_or_default();

        let streaming = self.is_streaming();
        let err_opt = self.streaming_error.borrow().clone();

        if rows.is_empty() && !streaming && err_opt.is_none() {
            let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            empty_card.add_css_class("nyx-preview-pane");
            empty_card.set_margin_top(24);
            let welcome = gtk4::Label::new(Some(tr(
                loc,
                "夜序原生 AI 助手已就绪",
                "Selandia Native AI Assistant Ready",
            )));
            welcome.add_css_class("nyx-section-title");
            welcome.set_halign(gtk4::Align::Start);

            let sub = gtk4::Label::new(Some(tr(
                loc,
                "支持本地 Ollama 与 OpenAI、Gemini、DeepSeek 流式对话；可一键附带剪贴板或桌面硬件遥测上下文。",
                "Supports local Ollama and OpenAI, Gemini, DeepSeek streaming with one-click clipboard and system telemetry context.",
            )));
            sub.add_css_class("nyx-caption");
            sub.set_wrap(true);
            sub.set_xalign(0.0);

            empty_card.append(&welcome);
            empty_card.append(&sub);
            self.messages_box.append(&empty_card);
            return;
        }

        for msg in rows {
            if msg.role == "system" {
                continue;
            }
            let is_user = msg.role == "user";
            self.messages_box.append(&build_message_bubble(
                is_user,
                &msg.content,
                None,
                loc,
                &self.ui_tx,
            ));
        }

        if streaming {
            let reasoning = self.streaming_reasoning.borrow().clone();
            let content = self.streaming_content.borrow().clone();
            let live_text = if content.is_empty() && reasoning.is_empty() {
                tr(loc, "正在思考并生成回复…", "Generating response…").to_string()
            } else {
                content
            };
            self.messages_box.append(&build_message_bubble(
                false,
                &live_text,
                (!reasoning.is_empty()).then_some(reasoning.as_str()),
                loc,
                &self.ui_tx,
            ));
        }

        if let Some(err_text) = err_opt {
            let err_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            err_card.add_css_class("nyx-notif-card");
            err_card.add_css_class("critical");
            let hdr = gtk4::Label::new(Some(tr(loc, "请求未完成", "Request Failed")));
            hdr.add_css_class("nyx-overline");
            hdr.set_halign(gtk4::Align::Start);
            let body = gtk4::Label::new(Some(&err_text));
            body.add_css_class("nyx-caption");
            body.set_wrap(true);
            body.set_xalign(0.0);
            err_card.append(&hdr);
            err_card.append(&body);
            self.messages_box.append(&err_card);
        }
    }

    fn scroll_to_bottom(&self) {
        let scroller = self.messages_scroller.clone();
        glib::idle_add_local_once(move || {
            let adj = scroller.vadjustment();
            adj.set_value((adj.upper() - adj.page_size()).max(adj.lower()));
        });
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
        if !dy.is_finite() {
            return;
        }
        let adj = self.messages_scroller.vadjustment();
        let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
        adj.set_value((adj.value() - dy).clamp(adj.lower(), max_v));
    }
}

fn preset_single_lang_label(preset: AiProviderPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (AiProviderPreset::Ollama, _) => "Ollama",
        (AiProviderPreset::OpenAiCompatible, UiLocale::ZhCn) => "OpenAI",
        (AiProviderPreset::OpenAiCompatible, UiLocale::EnUs) => "OpenAI",
        (AiProviderPreset::Gemini, UiLocale::ZhCn) => "Gemini",
        (AiProviderPreset::Gemini, UiLocale::EnUs) => "Google Gemini",
        (AiProviderPreset::DeepSeek, _) => "DeepSeek",
        (AiProviderPreset::Custom, UiLocale::ZhCn) => "自定义",
        (AiProviderPreset::Custom, UiLocale::EnUs) => "Custom",
    }
}

const fn preset_profile_id(preset: AiProviderPreset) -> &'static str {
    match preset {
        AiProviderPreset::Ollama => "ollama",
        AiProviderPreset::OpenAiCompatible => "openai",
        AiProviderPreset::Gemini => "google",
        AiProviderPreset::DeepSeek => "deepseek",
        AiProviderPreset::Custom => "custom",
    }
}

fn localize_default_conv_title(title: &str, locale: UiLocale) -> String {
    match (title.trim(), locale) {
        ("" | "New Chat" | "新对话" | "新建对话", UiLocale::ZhCn) => "新对话".to_string(),
        ("" | "New Chat" | "新对话" | "新建对话", UiLocale::EnUs) => "New Chat".to_string(),
        (other, _) => other.to_string(),
    }
}

fn extract_fenced_code_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut current = String::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                if !current.trim().is_empty() {
                    blocks.push(current.trim_end().to_string());
                }
                current.clear();
                in_fence = false;
            } else {
                in_fence = true;
            }
        } else if in_fence {
            current.push_str(line);
            current.push('\n');
        }
    }
    blocks
}

fn build_message_bubble(
    is_user: bool,
    content: &str,
    reasoning: Option<&str>,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nyx-ai-bubble");
    if is_user {
        card.add_css_class("user");
    }

    let role_lbl = gtk4::Label::new(Some(if is_user {
        tr(locale, "提问", "You")
    } else {
        tr(locale, "AI 回复", "Assistant")
    }));
    role_lbl.add_css_class("nyx-overline");
    role_lbl.set_halign(gtk4::Align::Start);
    card.append(&role_lbl);

    if let Some(think) = reasoning
        && !think.trim().is_empty()
    {
        let think_lbl = gtk4::Label::new(Some(think.trim()));
        think_lbl.add_css_class("nyx-caption");
        think_lbl.set_wrap(true);
        think_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        think_lbl.set_xalign(0.0);
        card.append(&think_lbl);
    }

    let body_lbl = gtk4::Label::new(Some(content));
    body_lbl.set_use_markup(false);
    body_lbl.set_selectable(true);
    body_lbl.set_wrap(true);
    body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    body_lbl.set_xalign(0.0);
    card.append(&body_lbl);

    if !is_user {
        let code_blocks = extract_fenced_code_blocks(content);
        let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

        let copy_reply_btn =
            gtk4::Button::with_label(tr(locale, "复制回复", "Copy Reply"));
        copy_reply_btn.add_css_class("nyx-action-btn");
        {
            let full = content.to_string();
            let toast_msg = tr(locale, "已复制 AI 回复", "Copied AI reply").to_string();
            let tx_c = tx.clone();
            copy_reply_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyPlainText {
                    text: full.clone(),
                    toast_label: Some(toast_msg.clone()),
                });
            });
        }
        act_row.append(&copy_reply_btn);

        if let Some(first_code) = code_blocks.first() {
            let joined_code = if code_blocks.len() == 1 {
                first_code.clone()
            } else {
                code_blocks.join("\n\n")
            };
            let copy_code_btn =
                gtk4::Button::with_label(tr(locale, "复制代码", "Copy Code"));
            copy_code_btn.add_css_class("nyx-action-btn");
            let toast_msg = tr(locale, "已复制代码片段", "Copied code block").to_string();
            let tx_c = tx.clone();
            copy_code_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyPlainText {
                    text: joined_code.clone(),
                    toast_label: Some(toast_msg.clone()),
                });
            });
            act_row.append(&copy_code_btn);
        }

        card.append(&act_row);
    }

    card
}
