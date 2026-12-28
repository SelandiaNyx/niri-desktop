//! Validated per-application environment editor. Rebuild rows from committed
//! data only. A failed write keeps the user's draft intact and never displays
//! the raw validation error, which may contain a secret or a control sequence.

use crate::domains::{
    app_controls::Controls, app_icon_widget, clear_box_children, configure_ellipsize,
    make_pill_button, set_pointer,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{app_preferences::AppPreference, validate_env_var_name, validate_env_var_value};
use std::rc::Rc;

pub(crate) fn format_custom_env_button_label(count: usize, locale: UiLocale) -> String {
    if count == 0 {
        tr(locale, "环境变量", "Custom Env").to_string()
    } else {
        match locale {
            UiLocale::ZhCn => format!("环境变量 ({count})"),
            UiLocale::EnUs => format!("Custom Env ({count})"),
        }
    }
}

pub(super) fn build_custom_env_editor(controls: &Rc<Controls>) -> gtk4::Box {
    let loc = controls.loc;
    let app = &controls.app;

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(390, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 22);
    let title_lbl = gtk4::Label::new(Some(app.localized_name(loc.as_code())));
    title_lbl.add_css_class("nd-nav-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    configure_ellipsize(&title_lbl, 28);

    let tag = gtk4::Label::new(Some(tr(loc, "环境变量", "Environment")));
    tag.add_css_class("nd-badge");
    tag.add_css_class("nd-user-content");
    head.append(&icon_w);
    head.append(&title_lbl);
    head.append(&tag);
    root.append(&head);

    let hint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "变量名须由大写字母、数字与下划线组成（不能以数字开头），禁止注入高危系统与链接器变量。",
        "Use uppercase letters, digits and underscores. Names cannot start with a digit. System and linker overrides are restricted.",
    )));
    hint_lbl.add_css_class("nd-caption");
    hint_lbl.set_halign(gtk4::Align::Start);
    hint_lbl.set_xalign(0.0);
    hint_lbl.set_wrap(true);
    root.append(&hint_lbl);

    let env_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let env_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(180)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&env_list_box)
        .build();
    root.append(&env_scroller);

    let add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let key_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "变量名", "VAR_NAME"))
        .hexpand(true)
        .build();
    key_entry.add_css_class("nd-user-content");
    key_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量名",
        "Environment variable name",
    ))]);

    let val_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "变量值", "value"))
        .hexpand(true)
        .build();
    val_entry.add_css_class("nd-user-content");
    val_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量值",
        "Environment variable value",
    ))]);

    let add_btn = gtk4::Button::with_label(tr(loc, "添加", "Add"));
    add_btn.add_css_class("nd-action-primary");
    set_pointer(&add_btn);
    add_row.append(&key_entry);
    add_row.append(&val_entry);
    add_row.append(&add_btn);
    root.append(&add_row);

    let err_lbl = gtk4::Label::new(None);
    err_lbl.add_css_class("nd-caption");
    err_lbl.set_halign(gtk4::Align::Start);
    err_lbl.set_xalign(0.0);
    err_lbl.set_wrap(true);
    err_lbl.set_visible(false);
    root.append(&err_lbl);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let clear_btn = make_pill_button(tr(loc, "清空环境变量", "Clear Env"), false);
    footer.append(&clear_btn);
    root.append(&footer);

    controls.enable_when_idle(&root);
    {
        let editor = controls.clone();
        let clear = clear_btn.downgrade();
        controls.bind(&env_list_box, move |list, record| {
            // Keep existing rows while a click is being handled. Removals only
            // become visible after a successful commit or a verified reload.
            if record.busy() {
                return;
            }
            clear_box_children(list);
            let fields = record.launch().custom_env;
            if let Some(clear) = clear.upgrade() {
                clear.set_sensitive(!fields.is_empty());
            }
            if fields.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "暂无自定义环境变量。",
                    "No custom environment variables.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_xalign(0.0);
                list.append(&empty);
            }
            for (key, value) in fields {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                let value = crate::domains::sanitize::sanitize_single_line(&value, 128);
                let text = gtk4::Label::new(Some(&format!("{key}={value}")));
                text.add_css_class("nd-user-content");
                text.add_css_class("nd-caption");
                text.set_xalign(0.0);
                text.set_hexpand(true);
                configure_ellipsize(&text, 34);
                let button = make_pill_button(tr(loc, "移除", "Remove"), false);
                let editor = editor.clone();
                button.connect_clicked(move |_| {
                    let mut launch = editor.record.launch();
                    launch.custom_env.remove(&key);
                    editor.save(AppPreference::Launch(launch));
                });
                row.append(&text);
                row.append(&button);
                list.append(&row);
            }
        });
    }

    let add = {
        let key = key_entry.downgrade();
        let value = val_entry.downgrade();
        let error = err_lbl.downgrade();
        let controls = controls.clone();
        Rc::new(move || {
            let (Some(k), Some(v), Some(err)) = (key.upgrade(), value.upgrade(), error.upgrade())
            else {
                return;
            };
            let name = k.text().trim().to_owned();
            let raw = v.text().to_string();
            let reason = if validate_env_var_name(&name).is_err() {
                Some(tr(
                    loc,
                    "变量名无效或受保护。",
                    "Invalid or protected variable name.",
                ))
            } else if validate_env_var_value(&raw).is_err() {
                Some(tr(
                    loc,
                    "变量值过长或包含控制字符。",
                    "The value is too long or contains control characters.",
                ))
            } else {
                None
            };
            if let Some(msg) = reason {
                err.set_text(msg);
                err.set_visible(true);
                return;
            }
            err.set_visible(false);
            let mut launch = controls.record.launch();
            launch.custom_env.insert(name, raw);
            let key = key.clone();
            let value = value.clone();
            controls.save_then(AppPreference::Launch(launch), move || {
                if let (Some(key), Some(value)) = (key.upgrade(), value.upgrade()) {
                    key.set_text("");
                    value.set_text("");
                }
            });
        })
    };
    for entry in [&key_entry, &val_entry] {
        let add = add.clone();
        entry.connect_activate(move |_| add());
    }
    add_btn.connect_clicked(move |_| add());
    let editor = controls.clone();
    clear_btn.connect_clicked(move |_| {
        let mut launch = editor.record.launch();
        launch.custom_env.clear();
        editor.save(AppPreference::Launch(launch));
    });
    root
}
