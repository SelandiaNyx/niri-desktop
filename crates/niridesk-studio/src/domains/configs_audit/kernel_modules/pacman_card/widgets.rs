//! Layout only. Keep the native list rows, presets and switch. The visible
//! local lines and reviewed changes are always selectable, noneditable
//! content. File text is never interpreted as markup or a message.

use super::MAX_DOWNLOADS;
use crate::domains::{
    build_list, build_list_row, build_section_card, make_pill_button, set_pointer,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) struct Widgets {
    pub badge: gtk4::Label,
    pub message: gtk4::Label,
    pub source: gtk4::Label,
    pub form: gtk4::Box,
    pub number: gtk4::SpinButton,
    pub presets: [(gtk4::Button, u32); 3],
    pub color: gtk4::Switch,
    pub buttons: gtk4::Box,
    pub reset: gtk4::Button,
    pub undo: gtk4::Button,
    pub save: gtk4::Button,
    pub preview: gtk4::Expander,
    pub lines: gtk4::Label,
    pub panel: gtk4::Box,
    pub summary: gtk4::Label,
    pub diff: gtk4::TextView,
    pub back: gtk4::Button,
    pub apply: gtk4::Button,
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_hexpand(true);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_xalign(0.);
    label
}

pub(super) fn build(loc: UiLocale) -> (gtk4::Box, gtk4::Button, Widgets) {
    let (card, actions, body) = build_section_card(
        tr(loc, "软件包下载与输出", "Package downloads and output"),
        Some(tr(
            loc,
            "调整同时下载的软件包数量和终端颜色。保存时只修改这两项，不会安装或升级软件。",
            "Choose how many packages can download at once and whether to use terminal colors. Saving changes only these settings and never installs or upgrades packages.",
        )),
    );
    let badge = gtk4::Label::new(None);
    let reload = make_pill_button(tr(loc, "重新读取", "Reload"), false);
    actions.append(&badge);
    actions.append(&reload);
    let source = caption("");
    let message = caption("");
    body.append(&source);
    body.append(&message);

    let form = build_list();
    let download = tr(loc, "并行下载数量", "Parallel downloads");
    let downloads = build_list_row(
        None,
        download,
        Some(tr(
            loc,
            "可设为 1 至 32。设为 1 时逐个下载。",
            "Choose 1 to 32. Set 1 to download one at a time.",
        )),
        false,
    );
    let segment = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    segment.add_css_class("nd-segmented");
    segment.add_css_class("linked");
    let presets = [5, 8, 10].map(|count| {
        let button = make_pill_button(&count.to_string(), false);
        segment.append(&button);
        (button, count)
    });
    downloads.trailing.append(&segment);
    let number = gtk4::SpinButton::with_range(1., f64::from(MAX_DOWNLOADS), 1.);
    number.set_numeric(true);
    number.set_digits(0);
    number.set_update_policy(gtk4::SpinButtonUpdatePolicy::IfValid);
    number.add_css_class("nd-tabular");
    number.set_width_chars(3);
    number.update_property(&[gtk4::accessible::Property::Label(download)]);
    downloads.trailing.append(&number);
    form.append(&downloads.root);
    let color_label = tr(loc, "终端彩色输出", "Terminal colors");
    let colors = build_list_row(None, color_label, None, false);
    let color = gtk4::Switch::new();
    color.set_valign(gtk4::Align::Center);
    color.update_property(&[gtk4::accessible::Property::Label(color_label)]);
    set_pointer(&color);
    colors.trailing.append(&color);
    form.append(&colors.root);
    body.append(&form);

    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let reset = make_pill_button(tr(loc, "放弃草稿", "Discard draft"), false);
    let undo = make_pill_button(tr(loc, "审阅撤销", "Review undo"), false);
    let save = make_pill_button(tr(loc, "审阅更改", "Review changes"), true);
    buttons.append(&reset);
    buttons.append(&undo);
    buttons.append(&save);
    body.append(&buttons);

    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let summary = caption("");
    panel.append(&summary);
    panel.append(&caption(tr(loc,
        "减号表示原行，加号表示新行，数字为行号。只会修改下列内容。",
        "Minus marks old lines and plus marks new lines. Numbers are line numbers. Only these lines will change.")));
    let diff = gtk4::TextView::new();
    diff.set_monospace(true);
    diff.set_editable(false);
    diff.add_css_class("nd-user-content");
    diff.add_css_class("nd-code-editor");
    diff.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "待确认的更改",
        "Changes to confirm",
    ))]);
    let scroller = gtk4::ScrolledWindow::builder()
        .min_content_height(110)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .child(&diff)
        .build();
    scroller.add_css_class("nd-code-scroll");
    panel.append(&scroller);
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let back = make_pill_button(tr(loc, "返回", "Back"), false);
    let apply = make_pill_button("", true);
    bar.append(&back);
    bar.append(&apply);
    panel.append(&bar);
    body.append(&panel);

    let preview = gtk4::Expander::new(Some(tr(loc, "查看本地配置片段", "View local settings")));
    let details = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    details.append(&caption(tr(loc,
        "按原行号列出前 12 条可识别的设置，可能包含已注释的示例。片段不能说明实际生效值。",
        "Up to 12 recognized lines are shown, including commented examples. These lines alone do not establish the active settings.")));
    let lines = caption("");
    lines.add_css_class("nd-user-content");
    lines.set_selectable(true);
    details.append(&lines);
    preview.set_child(Some(&details));
    preview.set_visible(false);
    body.append(&preview);
    (
        card,
        reload,
        Widgets {
            badge,
            message,
            source,
            form,
            number,
            presets,
            color,
            buttons,
            reset,
            undo,
            save,
            preview,
            lines,
            panel,
            summary,
            diff,
            back,
            apply,
        },
    )
}
