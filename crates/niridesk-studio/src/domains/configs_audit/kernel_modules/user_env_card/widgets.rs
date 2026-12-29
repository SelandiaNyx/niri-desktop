//! Widget construction and weak handle bundle for `"configs-user-env"`.
//!
//! - **Owns**: building the exact GTK widget tree, CSS classes (`.nd-user-content`, `.nd-badge`,
//!   `.nd-pill-btn`, `.nd-caption`, `.nd-tabular`), tooltips, and accessible labels, plus
//!   [`WeakUserEnvWidgets`] for cycle-free closure capture.
//! - **Does NOT own**: persistence, list population, or signal wiring (`render.rs`, `wiring.rs`).
//! - **Safety**: Path label text is sanitized for Bidi/control chars; read-only mode disables
//!   all editing inputs and preset buttons upfront with localized tooltips.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{UserEnvPreset, curated_user_env_presets};

use super::super::super::set_flow_children_unfocusable;
use super::format_and_sanitize::{default_user_env_status_copy, user_env_preset_tooltip};
use crate::domains::{build_section_card, configure_ellipsize, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;

/// Strong widget handles returned only during initial card assembly and wiring.
pub(super) struct UserEnvWidgets {
    pub(super) count_badge: gtk4::Label,
    pub(super) refresh_btn: gtk4::Button,
    pub(super) undo_btn: gtk4::Button,
    path_label: gtk4::Label,
    pub(super) key_entry: gtk4::Entry,
    pub(super) val_entry: gtk4::Entry,
    pub(super) btn_save_var: gtk4::Button,
    pub(super) preset_btns: Vec<(gtk4::Button, &'static UserEnvPreset)>,
    pub(super) status_lbl: gtk4::Label,
    pub(super) list_box: gtk4::Box,
}

impl UserEnvWidgets {
    pub(super) fn downgrade(&self) -> WeakUserEnvWidgets {
        WeakUserEnvWidgets {
            count_badge: self.count_badge.downgrade(),
            refresh_btn: self.refresh_btn.downgrade(),
            undo_btn: self.undo_btn.downgrade(),
            path_label: self.path_label.downgrade(),
            key_entry: self.key_entry.downgrade(),
            val_entry: self.val_entry.downgrade(),
            btn_save_var: self.btn_save_var.downgrade(),
            preset_btns: self
                .preset_btns
                .iter()
                .map(|(b, _)| b.downgrade())
                .collect(),
            status_lbl: self.status_lbl.downgrade(),
            list_box: self.list_box.downgrade(),
        }
    }
}

/// Weak widget handles captured by `render_fn`, `persist_vars`, and `trigger_load` so zero
/// strong GTK references cross closure or async task boundaries.
#[derive(Clone)]
pub(super) struct WeakUserEnvWidgets {
    pub(super) count_badge: glib::WeakRef<gtk4::Label>,
    pub(super) refresh_btn: glib::WeakRef<gtk4::Button>,
    pub(super) undo_btn: glib::WeakRef<gtk4::Button>,
    pub(super) path_label: glib::WeakRef<gtk4::Label>,
    pub(super) key_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) val_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) btn_save_var: glib::WeakRef<gtk4::Button>,
    pub(super) preset_btns: Vec<glib::WeakRef<gtk4::Button>>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) list_box: glib::WeakRef<gtk4::Box>,
}

pub(super) fn build_user_env_widgets(
    runtime: &StudioRuntime,
    loc: UiLocale,
) -> (gtk4::Box, UserEnvWidgets) {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "用户会话环境变量", "Session Environment Variables"),
        Some(tr(
            loc,
            "设置用户服务继承的变量，例如默认编辑器。可点选预设后保存。手写配置会保留，代理变量由系统代理卡片管理。",
            "Set variables for user services, such as your preferred editor. Choose a preset or enter your own. Other entries stay intact. Manage proxies on the proxy card.",
        )),
    );

    // Resolve XDG and the trusted home only in the background read.
    let dropin_path_lbl = gtk4::Label::new(None);
    dropin_path_lbl.add_css_class("nd-caption");
    dropin_path_lbl.add_css_class("nd-user-content");
    dropin_path_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&dropin_path_lbl, 64);
    body.append(&dropin_path_lbl);

    let count_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let undo_btn = make_pill_button(tr(loc, "撤销", "Undo"), false);
    undo_btn.set_visible(false);
    actions.append(&count_badge);
    actions.append(&undo_btn);
    actions.append(&refresh_btn);

    // Quick preset hints strip
    let preset_hdr = gtk4::Label::new(Some(tr(
        loc,
        "常用会话变量预设快捷填入：",
        "Quick-fill common session environment presets:",
    )));
    preset_hdr.add_css_class("nd-caption");
    preset_hdr.set_halign(gtk4::Align::Start);
    body.append(&preset_hdr);

    let preset_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    body.append(&preset_flow);

    // Editor input row
    let form_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let key_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "输入大写环境变量名", "Variable KEY (e.g. EDITOR)"))
        .width_chars(18)
        .build();
    key_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量键名",
        "Environment variable key",
    ))]);
    let val_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入变量值（禁止换行与控制字符）",
            "Variable VALUE (e.g. nvim)",
        ))
        .hexpand(true)
        .build();
    val_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量值",
        "Environment variable value",
    ))]);
    let btn_save_var = make_pill_button(tr(loc, "添加或更新", "Add / Update"), true);
    key_entry.add_css_class("nd-user-content");
    val_entry.add_css_class("nd-user-content");
    // Keep Save disabled until disk state finishes loading cleanly so early clicks cannot wipe
    // existing variables with an empty in-memory snapshot.
    btn_save_var.set_sensitive(false);
    if runtime.read_only_mode {
        key_entry.set_sensitive(false);
        val_entry.set_sensitive(false);
        key_entry.set_tooltip_text(Some(ro_tip));
        val_entry.set_tooltip_text(Some(ro_tip));
        btn_save_var.set_tooltip_text(Some(ro_tip));
    }
    form_row.append(&key_entry);
    form_row.append(&val_entry);
    form_row.append(&btn_save_var);
    body.append(&form_row);

    let mut preset_btns = Vec::new();
    for preset in curated_user_env_presets() {
        let lbl = gtk4::Label::new(Some(preset.key));
        lbl.add_css_class("nd-user-content");
        let p_btn = gtk4::Button::builder().child(&lbl).build();
        p_btn.add_css_class("nd-pill-btn");
        p_btn.set_tooltip_text(Some(user_env_preset_tooltip(preset, loc)));
        set_pointer(&p_btn);
        if runtime.read_only_mode {
            p_btn.set_sensitive(false);
        }
        preset_flow.insert(&p_btn, -1);
        preset_btns.push((p_btn, preset));
    }
    set_flow_children_unfocusable(&preset_flow);

    let status_lbl = gtk4::Label::new(Some(default_user_env_status_copy(loc)));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(110)
        .max_content_height(250)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    (
        card,
        UserEnvWidgets {
            count_badge,
            refresh_btn,
            undo_btn,
            path_label: dropin_path_lbl,
            key_entry,
            val_entry,
            btn_save_var,
            preset_btns,
            status_lbl,
            list_box,
        },
    )
}
