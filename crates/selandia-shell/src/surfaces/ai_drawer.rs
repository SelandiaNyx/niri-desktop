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
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::tr;
use selandia_ipc::{ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::{
    AiCancelHandle, AiConnectionSettings, AiConversationRow, AiMessageRow, AiProfile,
    AiProviderPreset, AiSessionManager, AiWorkspaceConfig, validate_and_classify_endpoint,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    clear_box_children, init_layer_window, install_reliable_focus_grab,
    trigger_reliable_focus_grab,
};

#[derive(Clone)]
enum CfgFeedback {
    InvalidUrl,
    EmptyModel,
    Saved,
}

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
    active_conversation_id: Rc<RefCell<Option<String>>>,
    provider_status_label: gtk4::Label,
    config_toggle_btn: gtk4::Button,
    config_toggle_lbl: gtk4::Label,
    config_toggle_icon: gtk4::Image,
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
    cfg_feedback_state: Rc<RefCell<Option<CfgFeedback>>>,
    messages_scroller: gtk4::ScrolledWindow,
    messages_box: gtk4::Box,
    live_body: Rc<RefCell<Option<gtk4::Label>>>,
    live_think: Rc<RefCell<Option<gtk4::Label>>>,
    live_think_expander: Rc<RefCell<Option<gtk4::Expander>>>,
    live_flush_scheduled: Rc<Cell<bool>>,
    last_user_prompt: Rc<RefCell<Option<(String, bool, bool)>>>,
    attach_clip_btn: gtk4::Button,
    diag_chip_btn: gtk4::Button,
    prompt_view: gtk4::TextView,
    send_or_stop_btn: gtk4::Button,
    hint_label: gtk4::Label,
    workspace_cache: Rc<RefCell<AiWorkspaceConfig>>,
    connecting: Rc<Cell<bool>>,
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
        let last_session_items: Rc<RefCell<Vec<(String, String)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let suppress_session_signal = Rc::new(Cell::new(false));
        let active_conversation_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let delete_armed = Rc::new(Cell::new(false));
        let delete_arm_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let workspace_cache = Rc::new(RefCell::new(model.ai_workspace.clone()));
        let cfg_feedback_state: Rc<RefCell<Option<CfgFeedback>>> = Rc::new(RefCell::new(None));
        let live_body: Rc<RefCell<Option<gtk4::Label>>> = Rc::new(RefCell::new(None));
        let live_think: Rc<RefCell<Option<gtk4::Label>>> = Rc::new(RefCell::new(None));
        let live_think_expander: Rc<RefCell<Option<gtk4::Expander>>> = Rc::new(RefCell::new(None));
        let live_flush_scheduled = Rc::new(Cell::new(false));
        let last_user_prompt: Rc<RefCell<Option<(String, bool, bool)>>> =
            Rc::new(RefCell::new(None));
        let connecting = Rc::new(Cell::new(false));
        let active_cancel: Rc<RefCell<Option<AiCancelHandle>>> = Rc::new(RefCell::new(None));
        let streaming_conv_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let streaming_reasoning = Rc::new(RefCell::new(String::new()));
        let streaming_content = Rc::new(RefCell::new(String::new()));
        let streaming_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let drawer_revealer = gtk4::Revealer::new();
        drawer_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        drawer_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        drawer_revealer.set_reveal_child(true);
        drawer_revealer.set_vexpand(true);

        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
        drawer.add_css_class("nyx-ai-drawer");
        drawer.set_size_request(420, -1);
        drawer.set_vexpand(true);
        drawer.set_margin_top(0);
        drawer.set_margin_bottom(0);
        drawer.set_margin_start(0);
        drawer.set_margin_end(0);

        // ---------------------------------------------------------------------
        // 1. Header: Title + New Chat (`Ctrl+N`) + Two-step Delete + Close (`Esc`)
        // ---------------------------------------------------------------------
        let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_label = gtk4::Label::new(Some(tr(loc, "AI 智能助手", "AI Assistant")));
        title_label.add_css_class("nyx-section-title");
        title_label.set_hexpand(true);
        title_label.set_halign(gtk4::Align::Start);

        let new_chat_btn = gtk4::Button::with_label(tr(loc, "新建对话", "New Chat"));
        new_chat_btn.add_css_class("nyx-action-btn");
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
        delete_chat_btn.add_css_class("nyx-icon-btn");
        delete_chat_btn.set_cursor_from_name(Some("pointer"));
        delete_chat_btn.set_focus_on_click(false);
        let delete_tip = tr(loc, "删除当前对话", "Delete current conversation");
        delete_chat_btn.set_tooltip_text(Some(delete_tip));
        delete_chat_btn.update_property(&[gtk4::accessible::Property::Label(delete_tip)]);
        {
            let tx = ui_tx.clone();
            let active_conv = Rc::clone(&active_conversation_id);
            let armed = Rc::clone(&delete_armed);
            let arm_timer = Rc::clone(&delete_arm_timer);
            let loc_ref = Rc::clone(&locale);
            delete_chat_btn.connect_clicked(move |btn| {
                let maybe_id = active_conv.borrow().clone();
                let Some(cid) = maybe_id else {
                    return;
                };
                if armed.get() {
                    if let Some(src) = arm_timer.borrow_mut().take() {
                        src.remove();
                    }
                    armed.set(false);
                    btn.remove_css_class("destructive");
                    let cur_loc = loc_ref.get();
                    let tip = tr(cur_loc, "删除当前对话", "Delete current conversation");
                    btn.set_tooltip_text(Some(tip));
                    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    let _ = tx.send(UiEvent::AiDeleteConversation(cid));
                } else {
                    if let Some(src) = arm_timer.borrow_mut().take() {
                        src.remove();
                    }
                    armed.set(true);
                    btn.add_css_class("destructive");
                    let cur_loc = loc_ref.get();
                    let arm_tip = tr(
                        cur_loc,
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
        close_btn.add_css_class("nyx-icon-btn");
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

        // Session Selector DropDown (custom ellipsized factory + search)
        let session_dropdown =
            gtk4::DropDown::from_strings(&[tr(loc, "新对话", "New Chat")]);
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

        let config_toggle_btn = gtk4::Button::new();
        config_toggle_btn.add_css_class("nyx-chip");
        config_toggle_btn.set_cursor_from_name(Some("pointer"));
        config_toggle_btn.set_focus_on_click(false);
        let cfg_tip = tr(loc, "展开或收起接口配置", "Toggle endpoint configuration");
        config_toggle_btn.set_tooltip_text(Some(cfg_tip));
        config_toggle_btn.update_property(&[gtk4::accessible::Property::Label(cfg_tip)]);
        let cfg_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let config_toggle_lbl = gtk4::Label::new(Some(tr(loc, "接口配置", "Endpoint")));
        let config_toggle_icon = gtk4::Image::from_icon_name("pan-down-symbolic");
        config_toggle_icon.set_pixel_size(16);
        cfg_btn_box.append(&config_toggle_lbl);
        cfg_btn_box.append(&config_toggle_icon);
        config_toggle_btn.set_child(Some(&cfg_btn_box));

        status_row.append(&provider_status_label);
        status_row.append(&config_toggle_btn);
        drawer.append(&status_row);

        let config_revealer = gtk4::Revealer::new();
        config_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        config_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        config_revealer.set_reveal_child(false);

        let cfg_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        cfg_card.add_css_class("nyx-bento-card");

        let selected_preset = Rc::new(Cell::new(AiProviderPreset::Ollama));
        let preset_flow = gtk4::FlowBox::new();
        preset_flow.set_selection_mode(gtk4::SelectionMode::None);
        preset_flow.set_column_spacing(4);
        preset_flow.set_row_spacing(4);
        preset_flow.set_max_children_per_line(5);
        preset_flow.set_homogeneous(false);
        let preset_btns = AiProviderPreset::ALL.map(|p| {
            let b = gtk4::Button::with_label(preset_single_lang_label(p, loc));
            b.add_css_class("nyx-chip");
            b.set_cursor_from_name(Some("pointer"));
            b.set_focus_on_click(false);
            preset_flow.insert(&b, -1);
            if let Some(child) = b.parent() {
                child.set_focusable(false);
            }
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
        save_cfg_btn.set_cursor_from_name(Some("pointer"));
        save_cfg_btn.set_focus_on_click(false);

        {
            let rev = config_revealer.clone();
            let icon = config_toggle_icon.clone();
            let ep = endpoint_entry.clone();
            config_toggle_btn.connect_clicked(move |btn| {
                let next = !rev.reveals_child();
                rev.set_reveal_child(next);
                icon.set_icon_name(Some(if next {
                    "pan-up-symbolic"
                } else {
                    "pan-down-symbolic"
                }));
                if next {
                    btn.add_css_class("active");
                    let _ = ep.grab_focus();
                } else {
                    btn.remove_css_class("active");
                }
            });
        }

        {
            let md = model_entry.clone();
            endpoint_entry.connect_activate(move |_| {
                let _ = md.grab_focus();
            });
        }
        {
            let env = api_env_entry.clone();
            model_entry.connect_activate(move |_| {
                let _ = env.grab_focus();
            });
        }
        {
            let save_c = save_cfg_btn.clone();
            api_env_entry.connect_activate(move |_| {
                save_c.emit_clicked();
            });
        }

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
            let fb_state = Rc::clone(&cfg_feedback_state);
            let rev = config_revealer.clone();
            let toggle_btn = config_toggle_btn.clone();
            let toggle_icon = config_toggle_icon.clone();
            let loc_ref = Rc::clone(&locale);
            let tx = ui_tx.clone();
            let initial_ws = Rc::clone(&workspace_cache);
            save_cfg_btn.connect_clicked(move |_| {
                let cur_loc = loc_ref.get();
                let ep = ep_e.text().trim().to_string();
                let md = md_e.text().trim().to_string();
                let env_name = env_e.text().trim().to_string();

                if let Err(_err) = validate_and_classify_endpoint(&ep) {
                    *fb_state.borrow_mut() = Some(CfgFeedback::InvalidUrl);
                    apply_cfg_feedback(&fb_lbl, Some(&CfgFeedback::InvalidUrl), cur_loc);
                    return;
                }
                if md.is_empty() {
                    *fb_state.borrow_mut() = Some(CfgFeedback::EmptyModel);
                    apply_cfg_feedback(&fb_lbl, Some(&CfgFeedback::EmptyModel), cur_loc);
                    return;
                }

                let p = sel_ref.get();
                let profile_id = preset_profile_id(p);
                let mut ws = initial_ws.borrow().clone();
                let prev_settings = ws
                    .profiles
                    .iter()
                    .find(|pr| pr.id == profile_id)
                    .map(|pr| &pr.settings);
                let new_settings = AiConnectionSettings {
                    provider: if p == AiProviderPreset::Ollama {
                        "ollama".to_string()
                    } else {
                        "openai-compatible".to_string()
                    },
                    endpoint: ep,
                    model: md,
                    api_key_env: env_name,
                    api_key: prev_settings.and_then(|s| s.api_key.clone()),
                    system_prompt: prev_settings
                        .map(|s| s.system_prompt.clone())
                        .unwrap_or_default(),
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

                *fb_state.borrow_mut() = Some(CfgFeedback::Saved);
                apply_cfg_feedback(&fb_lbl, Some(&CfgFeedback::Saved), cur_loc);
                rev.set_reveal_child(false);
                toggle_btn.remove_css_class("active");
                toggle_icon.set_icon_name(Some("pan-down-symbolic"));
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
        messages_box.set_margin_end(8);
        messages_scroller.set_child(Some(&messages_box));
        drawer.append(&messages_scroller);

        // ---------------------------------------------------------------------
        // 4. Quick Context Chips (`附带剪贴板` `Ctrl+L`, `系统状态诊断`)
        // ---------------------------------------------------------------------
        let chips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let attach_clip_btn = gtk4::Button::with_label(tr(
            loc,
            "附带剪贴板",
            "Attach Clipboard",
        ));
        attach_clip_btn.add_css_class("nyx-chip");
        attach_clip_btn.set_cursor_from_name(Some("pointer"));
        attach_clip_btn.set_focus_on_click(false);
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
        diag_chip_btn.set_cursor_from_name(Some("pointer"));
        diag_chip_btn.set_focus_on_click(false);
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
        prompt_view.set_accepts_tab(false);
        prompt_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        prompt_view.set_top_margin(8);
        prompt_view.set_bottom_margin(8);
        prompt_view.set_left_margin(10);
        prompt_view.set_right_margin(10);
        prompt_scroller.set_child(Some(&prompt_view));

        let send_or_stop_btn = gtk4::Button::with_label(tr(loc, "发送", "Send"));
        send_or_stop_btn.add_css_class("nyx-action-btn");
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
        hint_label.add_css_class("nyx-caption");
        hint_label.set_halign(gtk4::Align::Start);
        drawer.append(&hint_label);

        drawer_revealer.set_child(Some(&drawer));
        outer.append(&drawer_revealer);
        window.set_child(Some(&outer));

        install_reliable_focus_grab(&window, &prompt_view, &pending_focus);

        // Re-focus prompt_view cleanly whenever save_cfg_btn collapses config_revealer
        {
            let pv_focus = prompt_view.clone();
            let rev_c = config_revealer.clone();
            save_cfg_btn.connect_clicked(move |_| {
                if !rev_c.reveals_child() {
                    let _ = pv_focus.grab_focus();
                }
            });
        }

        // Shared prompt submit closure
        let submit_prompt = {
            let pv = prompt_view.clone();
            let clip_btn = attach_clip_btn.clone();
            let diag_btn = diag_chip_btn.clone();
            let conn_ref = Rc::clone(&connecting);
            let cancel_ref = Rc::clone(&active_cancel);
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
                    let _ = pv.grab_focus();
                    return;
                }
                buf.set_text("");
                clip_btn.remove_css_class("active");
                diag_btn.remove_css_class("active");
                *last_prompt.borrow_mut() =
                    Some((effective_prompt.clone(), attach_clip, attach_diag));
                let _ = tx.send(UiEvent::AiSubmitPrompt {
                    prompt: effective_prompt,
                    attach_clipboard: attach_clip,
                    attach_diagnostics: attach_diag,
                });
                let _ = pv.grab_focus();
            }
        };

        {
            let sp = submit_prompt.clone();
            send_or_stop_btn.connect_clicked(move |_| sp());
        }

        // Prompt view key handler (`Enter` sends only when IME preedit is inactive; `Shift+Enter` inserts newline)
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
            let clip_btn_ref = attach_clip_btn.clone();
            let diag_btn_ref = diag_chip_btn.clone();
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
                    if buf.char_count() == 0
                        && let Some((ref prev_txt, prev_clip, prev_diag)) =
                            *last_prompt_ref.borrow()
                    {
                        buf.set_text(prev_txt);
                        let end = buf.end_iter();
                        buf.place_cursor(&end);
                        if prev_clip {
                            clip_btn_ref.add_css_class("active");
                        } else {
                            clip_btn_ref.remove_css_class("active");
                        }
                        if prev_diag {
                            diag_btn_ref.add_css_class("active");
                        } else {
                            diag_btn_ref.remove_css_class("active");
                        }
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            });
            prompt_view.add_controller(prompt_keys);
        }

        // Window-level Capture keyboard controller (Progressive `Esc`, `Ctrl+N`, `Ctrl+L` focus prompt)
        {
            let win_c = window.clone();
            let rev_c = config_revealer.clone();
            let cfg_btn_c = config_toggle_btn.clone();
            let cfg_icon_c = config_toggle_icon.clone();
            let pv_c = prompt_view.clone();
            let conn_ref = Rc::clone(&connecting);
            let cancel_ref = Rc::clone(&active_cancel);
            let tx = ui_tx.clone();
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
                    if rev_c.reveals_child() {
                        rev_c.set_reveal_child(false);
                        cfg_btn_c.remove_css_class("active");
                        cfg_icon_c.set_icon_name(Some("pan-down-symbolic"));
                        let _ = pv_c.grab_focus();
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
            window.add_controller(win_keys);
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
            active_conversation_id,
            provider_status_label,
            config_toggle_btn,
            config_toggle_lbl,
            config_toggle_icon,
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
            cfg_feedback_state,
            messages_scroller,
            messages_box,
            live_body,
            live_think,
            live_think_expander,
            live_flush_scheduled,
            last_user_prompt,
            attach_clip_btn,
            diag_chip_btn,
            prompt_view,
            send_or_stop_btn,
            hint_label,
            workspace_cache,
            connecting,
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
        if let Some(src) = self.delete_arm_timer.borrow_mut().take() {
            src.remove();
        }
        if self.delete_armed.replace(false) {
            self.delete_chat_btn.remove_css_class("destructive");
            let tip = tr(self.locale.get(), "删除当前对话", "Delete current conversation");
            self.delete_chat_btn.set_tooltip_text(Some(tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(tip)]);
        }
    }

    pub fn set_config_expanded(&self, expanded: bool) {
        self.config_revealer.set_reveal_child(expanded);
        self.config_toggle_icon.set_icon_name(Some(if expanded {
            "pan-up-symbolic"
        } else {
            "pan-down-symbolic"
        }));
        if expanded {
            self.config_toggle_btn.add_css_class("active");
            let _ = self.endpoint_entry.grab_focus();
        } else {
            self.config_toggle_btn.remove_css_class("active");
        }
    }

    pub fn active_conversation_id(&self) -> Option<String> {
        self.active_conversation_id.borrow().clone()
    }

    pub fn set_active_conversation_id(&self, conv_id: Option<String>) {
        if *self.active_conversation_id.borrow() != conv_id {
            self.disarm_delete();
        }
        *self.active_conversation_id.borrow_mut() = conv_id;
    }

    fn disarm_delete(&self) {
        if let Some(src) = self.delete_arm_timer.borrow_mut().take() {
            src.remove();
        }
        self.delete_armed.set(false);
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

    pub fn set_connecting(&self, connecting: bool) {
        self.connecting.set(connecting);
        if connecting {
            *self.streaming_conv_id.borrow_mut() = self.active_conversation_id.borrow().clone();
            *self.streaming_error.borrow_mut() = None;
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
        *self.streaming_conv_id.borrow_mut() = Some(conversation_id.clone());
        self.streaming_reasoning.borrow_mut().clear();
        self.streaming_content.borrow_mut().clear();
        *self.streaming_error.borrow_mut() = None;
        *self.active_conversation_id.borrow_mut() = Some(conversation_id);
        self.sync_from_model(model);
        self.scroll_to_bottom();
    }

    pub fn append_stream_delta(&self, is_reasoning: bool, delta: &str, _model: &ShellModel) {
        if is_reasoning {
            self.streaming_reasoning.borrow_mut().push_str(delta);
        } else {
            self.streaming_content.borrow_mut().push_str(delta);
        }
        if self.live_flush_scheduled.replace(true) {
            return;
        }
        let flush_flag = Rc::clone(&self.live_flush_scheduled);
        let live_body_ref = Rc::clone(&self.live_body);
        let live_think_ref = Rc::clone(&self.live_think);
        let live_exp_ref = Rc::clone(&self.live_think_expander);
        let stream_conv = Rc::clone(&self.streaming_conv_id);
        let active_conv = Rc::clone(&self.active_conversation_id);
        let reasoning_ref = Rc::clone(&self.streaming_reasoning);
        let content_ref = Rc::clone(&self.streaming_content);
        let scroller = self.messages_scroller.clone();
        let loc_ref = Rc::clone(&self.locale);
        glib::timeout_add_local_once(Duration::from_millis(33), move || {
            flush_flag.set(false);
            if *stream_conv.borrow() != *active_conv.borrow() {
                return;
            }
            let stick = is_near_bottom(&scroller);
            let reasoning = reasoning_ref.borrow().clone();
            let content = content_ref.borrow().clone();
            let think_trimmed = reasoning.trim();

            if let Some(ref exp) = *live_exp_ref.borrow() {
                let has_think = !think_trimmed.is_empty();
                exp.set_visible(has_think);
                if has_think {
                    exp.set_expanded(content.trim().is_empty());
                }
            }
            if let Some(ref tl) = *live_think_ref.borrow() {
                tl.set_text(think_trimmed);
            }
            if let Some(ref bl) = *live_body_ref.borrow() {
                let loc = loc_ref.get();
                if content.is_empty() && think_trimmed.is_empty() {
                    bl.set_text(tr(loc, "正在思考并生成回复…", "Generating response…"));
                } else {
                    bl.set_text(&content);
                }
            }
            if stick {
                let adj = scroller.vadjustment();
                let sc = scroller.clone();
                glib::idle_add_local_once(move || {
                    let a = sc.vadjustment();
                    a.set_value((a.upper() - a.page_size()).max(a.lower()));
                });
                let _ = adj;
            }
        });
    }

    pub fn finish_stream_ui(&self, error: Option<String>, model: &ShellModel) {
        let stick = is_near_bottom(&self.messages_scroller);
        self.connecting.set(false);
        *self.active_cancel.borrow_mut() = None;
        self.live_flush_scheduled.set(false);
        *self.live_body.borrow_mut() = None;
        *self.live_think.borrow_mut() = None;
        *self.live_think_expander.borrow_mut() = None;
        self.streaming_reasoning.borrow_mut().clear();
        self.streaming_content.borrow_mut().clear();
        if error.is_none() {
            *self.streaming_conv_id.borrow_mut() = None;
        }
        *self.streaming_error.borrow_mut() = error;
        self.sync_from_model(model);
        if stick {
            self.scroll_to_bottom();
        }
    }

    pub fn cancel_active_stream(&self, model: &ShellModel) -> bool {
        let was_connecting = self.connecting.replace(false);
        let maybe_handle = self.active_cancel.borrow_mut().take();
        if let Some(handle) = maybe_handle {
            handle.cancel();
            self.live_flush_scheduled.set(false);
            *self.live_body.borrow_mut() = None;
            *self.live_think.borrow_mut() = None;
            *self.live_think_expander.borrow_mut() = None;
            self.streaming_reasoning.borrow_mut().clear();
            self.streaming_content.borrow_mut().clear();
            *self.streaming_conv_id.borrow_mut() = None;
            *self.streaming_error.borrow_mut() = None;
            self.sync_from_model(model);
            true
        } else if was_connecting {
            self.live_flush_scheduled.set(false);
            *self.live_body.borrow_mut() = None;
            *self.live_think.borrow_mut() = None;
            *self.live_think_expander.borrow_mut() = None;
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
        *self.workspace_cache.borrow_mut() = model.ai_workspace.clone();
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

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);
        self.drawer.set_spacing(gap);
        self.drawer.set_margin_top(0);
        self.drawer.set_margin_bottom(0);
        self.drawer.set_margin_start(0);
        self.drawer.set_margin_end(0);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        self.config_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });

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
        self.config_toggle_lbl
            .set_text(tr(loc, "接口配置", "Endpoint"));
        let cfg_tip = tr(loc, "展开或收起接口配置", "Toggle endpoint configuration");
        self.config_toggle_btn.set_tooltip_text(Some(cfg_tip));
        self.config_toggle_btn
            .update_property(&[gtk4::accessible::Property::Label(cfg_tip)]);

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
        apply_cfg_feedback(
            &self.cfg_feedback_label,
            self.cfg_feedback_state.borrow().as_ref(),
            loc,
        );

        self.attach_clip_btn.set_label(tr(
            loc,
            "附带剪贴板",
            "Attach Clipboard",
        ));
        self.diag_chip_btn
            .set_label(tr(loc, "系统状态诊断", "System Diagnostics"));

        let streaming = self.is_streaming();
        sync_send_or_stop_button(&self.send_or_stop_btn, streaming, loc);
        self.hint_label.set_text(tr(
            loc,
            "Enter 发送 · Shift+Enter 换行 · ↑ 召回上条 · Ctrl+L 聚焦 · Ctrl+N 新对话 · Esc 停止/关闭",
            "Enter Send · Shift+Enter Newline · ↑ Recall · Ctrl+L Focus · Ctrl+N New · Esc Stop/Close",
        ));

        // Provider status bar (pure single-language provider name in ZhCn!)
        if let Some(profile) = model.ai_workspace.active_profile_entry() {
            let preset = profile.settings.inferred_preset();
            let pname = preset_single_lang_label(preset, loc);
            if loc.is_zh() {
                if profile.settings.model.is_empty() {
                    self.provider_status_label
                        .set_text(&format!("当前推理服务：{pname}（默认）"));
                } else {
                    self.provider_status_label
                        .set_text(&format!("当前推理服务：{pname}"));
                }
            } else {
                let m = if profile.settings.model.is_empty() {
                    "default"
                } else {
                    &profile.settings.model
                };
                self.provider_status_label
                    .set_text(&format!("Provider: {pname} · {m}"));
            }
        }

        // Session list synchronization (diff IDs & titles before replacing StringList!)
        let mgr = AiSessionManager::new(&model.store);
        let convs: Vec<AiConversationRow> = mgr.list_conversations(None, 40).unwrap_or_default();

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
            *self.active_conversation_id.borrow_mut() = None;
            self.disarm_delete();
            self.delete_chat_btn.set_sensitive(false);
        } else {
            let cur_id = self.active_conversation_id.borrow().clone();
            let resolved_idx = cur_id
                .as_deref()
                .and_then(|cid| convs.iter().position(|c| c.id == cid))
                .unwrap_or(0);
            *self.active_conversation_id.borrow_mut() = Some(convs[resolved_idx].id.clone());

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

        self.render_messages(model);
    }

    fn render_messages(&self, model: &ShellModel) {
        let loc = model.locale();
        let saved_v = self.messages_scroller.vadjustment().value();

        *self.live_body.borrow_mut() = None;
        *self.live_think.borrow_mut() = None;
        *self.live_think_expander.borrow_mut() = None;
        clear_box_children(&self.messages_box);

        let mgr = AiSessionManager::new(&model.store);
        let active_cid = self.active_conversation_id.borrow().clone();
        let rows: Vec<AiMessageRow> = active_cid
            .as_deref()
            .and_then(|cid| mgr.load_messages(cid).ok())
            .unwrap_or_default();

        let stream_matches_active = {
            let sc = self.streaming_conv_id.borrow();
            sc.is_some() && *sc == active_cid
        };
        let show_live = self.is_streaming() && stream_matches_active;
        let err_opt = if stream_matches_active || self.streaming_conv_id.borrow().is_none() {
            self.streaming_error.borrow().clone()
        } else {
            None
        };

        if rows.is_empty() && !show_live && err_opt.is_none() {
            let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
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

            let starters_flow = gtk4::FlowBox::new();
            starters_flow.set_selection_mode(gtk4::SelectionMode::None);
            starters_flow.set_column_spacing(6);
            starters_flow.set_row_spacing(6);
            starters_flow.set_max_children_per_line(2);
            starters_flow.set_homogeneous(false);

            let starters: [(&str, bool); 3] = match loc {
                UiLocale::ZhCn => [
                    ("总结系统与硬件状态", true),
                    ("解释最近的桌面报错", false),
                    ("编写工作区快捷键配置", false),
                ],
                UiLocale::EnUs => [
                    ("Summarize system status", true),
                    ("Explain recent errors", false),
                    ("Draft a keybind snippet", false),
                ],
            };
            for (prompt_txt, with_diag) in starters {
                let chip = gtk4::Button::with_label(prompt_txt);
                chip.add_css_class("nyx-chip");
                chip.set_cursor_from_name(Some("pointer"));
                chip.set_focus_on_click(false);
                let tx = self.ui_tx.clone();
                let p_owned = prompt_txt.to_string();
                let last_p = Rc::clone(&self.last_user_prompt);
                chip.connect_clicked(move |_| {
                    *last_p.borrow_mut() = Some((p_owned.clone(), false, with_diag));
                    let _ = tx.send(UiEvent::AiSubmitPrompt {
                        prompt: p_owned.clone(),
                        attach_clipboard: false,
                        attach_diagnostics: with_diag,
                    });
                });
                starters_flow.insert(&chip, -1);
                if let Some(child) = chip.parent() {
                    child.set_focusable(false);
                }
            }

            let cfg_cta = gtk4::Button::with_label(tr(loc, "配置接口", "Configure Endpoint"));
            cfg_cta.add_css_class("nyx-action-btn");
            cfg_cta.set_cursor_from_name(Some("pointer"));
            cfg_cta.set_halign(gtk4::Align::Start);
            cfg_cta.set_focus_on_click(false);
            {
                let rev = self.config_revealer.clone();
                let btn = self.config_toggle_btn.clone();
                let icon = self.config_toggle_icon.clone();
                let ep = self.endpoint_entry.clone();
                cfg_cta.connect_clicked(move |_| {
                    rev.set_reveal_child(true);
                    btn.add_css_class("active");
                    icon.set_icon_name(Some("pan-up-symbolic"));
                    let _ = ep.grab_focus();
                });
            }

            empty_card.append(&welcome);
            empty_card.append(&sub);
            empty_card.append(&starters_flow);
            empty_card.append(&cfg_cta);
            self.messages_box.append(&empty_card);
            return;
        }

        for msg in rows {
            if msg.role == "system" {
                continue;
            }
            let is_user = msg.role == "user";
            let (bubble, _, _, _) =
                build_message_bubble(is_user, &msg.content, None, false, loc, &self.ui_tx);
            self.messages_box.append(&bubble);
        }

        if show_live {
            let reasoning = self.streaming_reasoning.borrow().clone();
            let content = self.streaming_content.borrow().clone();
            let live_text = if content.is_empty() && reasoning.is_empty() {
                tr(loc, "正在思考并生成回复…", "Generating response…").to_string()
            } else {
                content
            };
            let (bubble, body_lbl, think_lbl, think_exp) = build_message_bubble(
                false,
                &live_text,
                Some(reasoning.as_str()),
                true,
                loc,
                &self.ui_tx,
            );
            *self.live_body.borrow_mut() = body_lbl;
            *self.live_think.borrow_mut() = think_lbl;
            *self.live_think_expander.borrow_mut() = think_exp;
            self.messages_box.append(&bubble);
        }

        if let Some(err_text) = err_opt {
            let err_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            err_card.add_css_class("nyx-notif-card");
            err_card.add_css_class("critical");
            let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let hdr = gtk4::Label::new(Some(tr(loc, "请求未完成", "Request Failed")));
            hdr.add_css_class("nyx-overline");
            hdr.set_hexpand(true);
            hdr.set_halign(gtk4::Align::Start);
            let retry_btn = gtk4::Button::with_label(tr(loc, "重试", "Retry"));
            retry_btn.add_css_class("nyx-action-btn");
            retry_btn.set_cursor_from_name(Some("pointer"));
            retry_btn.set_focus_on_click(false);
            {
                let last_p = Rc::clone(&self.last_user_prompt);
                let err_slot = Rc::clone(&self.streaming_error);
                let card_c = err_card.clone();
                let tx = self.ui_tx.clone();
                retry_btn.connect_clicked(move |_| {
                    *err_slot.borrow_mut() = None;
                    if let Some((p, ac, ad)) = last_p.borrow().clone() {
                        card_c.set_visible(false);
                        let _ = tx.send(UiEvent::AiSubmitPrompt {
                            prompt: p,
                            attach_clipboard: ac,
                            attach_diagnostics: ad,
                        });
                    }
                });
            }
            hdr_row.append(&hdr);
            hdr_row.append(&retry_btn);

            let body = gtk4::Label::new(Some(&err_text));
            body.add_css_class("nyx-caption");
            body.set_selectable(true);
            body.set_wrap(true);
            body.set_wrap_mode(pango::WrapMode::WordChar);
            body.set_xalign(0.0);
            err_card.append(&hdr_row);
            err_card.append(&body);
            self.messages_box.append(&err_card);
        }

        // Preserve user's scroll position when rebuilding history (streaming/submit explicitly scrolls)
        let sc = self.messages_scroller.clone();
        glib::idle_add_local_once(move || {
            let adj = sc.vadjustment();
            let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
            adj.set_value(saved_v.clamp(adj.lower(), max_v));
        });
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

fn is_near_bottom(scroller: &gtk4::ScrolledWindow) -> bool {
    let adj = scroller.vadjustment();
    adj.value() >= adj.upper() - adj.page_size() - 24.0
}

fn apply_cfg_feedback(lbl: &gtk4::Label, state: Option<&CfgFeedback>, loc: UiLocale) {
    lbl.remove_css_class("error");
    lbl.remove_css_class("success");
    match state {
        None => lbl.set_visible(false),
        Some(CfgFeedback::InvalidUrl) => {
            lbl.add_css_class("error");
            lbl.set_text(tr(
                loc,
                "接口地址校验未通过：远程接口须使用 HTTPS，本地接口支持 HTTP",
                "Invalid endpoint URL: remote hosts require HTTPS",
            ));
            lbl.set_visible(true);
        }
        Some(CfgFeedback::EmptyModel) => {
            lbl.add_css_class("error");
            lbl.set_text(tr(
                loc,
                "模型名称不能为空",
                "Model identifier must not be empty",
            ));
            lbl.set_visible(true);
        }
        Some(CfgFeedback::Saved) => {
            lbl.add_css_class("success");
            lbl.set_text(tr(loc, "接口配置已保存", "Configuration saved"));
            lbl.set_visible(true);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ContentSegment {
    Text(String),
    Code(String),
}

fn split_content_segments(text: &str) -> Vec<ContentSegment> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut cur_text = String::new();
    let mut cur_code = String::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                if !cur_code.trim().is_empty() {
                    out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
                }
                cur_code.clear();
                in_fence = false;
            } else {
                if !cur_text.trim().is_empty() {
                    out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
                }
                cur_text.clear();
                in_fence = true;
            }
        } else if in_fence {
            cur_code.push_str(line);
            cur_code.push('\n');
        } else {
            cur_text.push_str(line);
            cur_text.push('\n');
        }
    }
    if in_fence && !cur_code.trim().is_empty() {
        out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
    } else if !cur_text.trim().is_empty() {
        out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
    }
    out
}

fn sync_send_or_stop_button(btn: &gtk4::Button, streaming: bool, loc: UiLocale) {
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

fn build_message_bubble(
    is_user: bool,
    content: &str,
    reasoning: Option<&str>,
    is_live: bool,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> (
    gtk4::Box,
    Option<gtk4::Label>,
    Option<gtk4::Label>,
    Option<gtk4::Expander>,
) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nyx-ai-bubble");
    if is_user {
        card.add_css_class("user");
        card.set_halign(gtk4::Align::End);
        card.set_margin_start(48);
    }

    let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let role_lbl = gtk4::Label::new(Some(if is_user {
        tr(locale, "提问", "You")
    } else {
        tr(locale, "AI 回复", "Assistant")
    }));
    role_lbl.add_css_class("nyx-overline");
    role_lbl.set_hexpand(true);
    role_lbl.set_halign(gtk4::Align::Start);
    hdr_row.append(&role_lbl);

    if is_live {
        let spinner = gtk4::Spinner::new();
        spinner.start();
        hdr_row.append(&spinner);
    } else if !is_user {
        let copy_reply_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        copy_reply_btn.add_css_class("nyx-icon-btn");
        copy_reply_btn.set_cursor_from_name(Some("pointer"));
        copy_reply_btn.set_focus_on_click(false);
        let tip = tr(locale, "复制回复", "Copy Reply");
        copy_reply_btn.set_tooltip_text(Some(tip));
        copy_reply_btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
        let full = content.to_string();
        let toast_msg = tr(locale, "已复制 AI 回复", "Copied AI reply").to_string();
        let tx_c = tx.clone();
        copy_reply_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::CopyPlainText {
                text: full.clone(),
                toast_label: Some(toast_msg.clone()),
            });
        });
        hdr_row.append(&copy_reply_btn);
    }
    card.append(&hdr_row);

    let mut think_lbl_out = None;
    let mut think_exp_out = None;
    if let Some(think) = reasoning
        && (is_live || !think.trim().is_empty())
    {
        let exp = gtk4::Expander::new(Some(tr(locale, "思考过程", "Reasoning")));
        let think_scroll = gtk4::ScrolledWindow::new();
        think_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        think_scroll.set_max_content_height(160);
        think_scroll.set_propagate_natural_height(true);

        let think_lbl = gtk4::Label::new(Some(think.trim()));
        think_lbl.add_css_class("nyx-caption");
        think_lbl.set_wrap(true);
        think_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        think_lbl.set_xalign(0.0);
        think_scroll.set_child(Some(&think_lbl));
        exp.set_child(Some(&think_scroll));

        let has_think = !think.trim().is_empty();
        exp.set_visible(has_think);
        exp.set_expanded(is_live && has_think && content.trim().is_empty());
        card.append(&exp);

        if is_live {
            think_lbl_out = Some(think_lbl);
            think_exp_out = Some(exp);
        }
    }

    if is_live || is_user {
        let body_lbl = gtk4::Label::new(Some(content));
        body_lbl.set_use_markup(false);
        body_lbl.set_selectable(true);
        body_lbl.set_wrap(true);
        body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        body_lbl.set_xalign(0.0);
        card.append(&body_lbl);
        let live_b = is_live.then_some(body_lbl);
        return (card, live_b, think_lbl_out, think_exp_out);
    }

    let segments = split_content_segments(content);
    if segments.is_empty() {
        let body_lbl = gtk4::Label::new(Some(content));
        body_lbl.set_use_markup(false);
        body_lbl.set_selectable(true);
        body_lbl.set_wrap(true);
        body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        body_lbl.set_xalign(0.0);
        card.append(&body_lbl);
    } else {
        for seg in segments {
            match seg {
                ContentSegment::Text(txt) => {
                    let lbl = gtk4::Label::new(Some(&txt));
                    lbl.set_use_markup(false);
                    lbl.set_selectable(true);
                    lbl.set_wrap(true);
                    lbl.set_wrap_mode(pango::WrapMode::WordChar);
                    lbl.set_xalign(0.0);
                    card.append(&lbl);
                }
                ContentSegment::Code(code) => {
                    let code_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    code_box.add_css_class("nyx-code-preview");
                    let code_lbl = gtk4::Label::new(Some(&code));
                    code_lbl.set_use_markup(false);
                    code_lbl.set_selectable(true);
                    code_lbl.set_wrap(true);
                    code_lbl.set_wrap_mode(pango::WrapMode::Char);
                    code_lbl.set_xalign(0.0);
                    code_lbl.set_hexpand(true);

                    let copy_code_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
                    copy_code_btn.add_css_class("nyx-icon-btn");
                    copy_code_btn.set_cursor_from_name(Some("pointer"));
                    copy_code_btn.set_valign(gtk4::Align::Start);
                    copy_code_btn.set_focus_on_click(false);
                    let tip = tr(locale, "复制代码", "Copy Code");
                    copy_code_btn.set_tooltip_text(Some(tip));
                    copy_code_btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    let toast_msg =
                        tr(locale, "已复制代码片段", "Copied code block").to_string();
                    let tx_c = tx.clone();
                    copy_code_btn.connect_clicked(move |_| {
                        let _ = tx_c.send(UiEvent::CopyPlainText {
                            text: code.clone(),
                            toast_label: Some(toast_msg.clone()),
                        });
                    });

                    code_box.append(&code_lbl);
                    code_box.append(&copy_code_btn);
                    card.append(&code_box);
                }
            }
        }
    }

    (card, None, think_lbl_out, think_exp_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_content_segments_separates_text_and_fenced_code_cleanly() {
        let md = "Intro line\n```rust\nfn main() {}\n```\nMiddle text\n```sh\necho hi";
        let segs = split_content_segments(md);
        assert_eq!(
            segs,
            vec![
                ContentSegment::Text("Intro line".to_string()),
                ContentSegment::Code("fn main() {}".to_string()),
                ContentSegment::Text("Middle text".to_string()),
                ContentSegment::Code("echo hi".to_string()),
            ]
        );
        assert!(split_content_segments("   \n```\n   \n```\n").is_empty());
    }

    #[test]
    fn split_content_segments_and_conv_title_handle_edge_cases() {
        let multi = "```python\nprint('a')\n```\n\n```\nraw block\n```\nTrailing note";
        assert_eq!(
            split_content_segments(multi),
            vec![
                ContentSegment::Code("print('a')".to_string()),
                ContentSegment::Code("raw block".to_string()),
                ContentSegment::Text("Trailing note".to_string()),
            ]
        );
        assert_eq!(
            split_content_segments("Plain markdown reply"),
            vec![ContentSegment::Text("Plain markdown reply".to_string())]
        );
        assert_eq!(localize_default_conv_title("", UiLocale::ZhCn), "新对话");
        assert_eq!(
            localize_default_conv_title("New Chat", UiLocale::ZhCn),
            "新对话"
        );
        assert_eq!(
            localize_default_conv_title("新建对话", UiLocale::EnUs),
            "New Chat"
        );
        assert_eq!(
            localize_default_conv_title("Wayland IPC Debug", UiLocale::EnUs),
            "Wayland IPC Debug"
        );
    }
}
