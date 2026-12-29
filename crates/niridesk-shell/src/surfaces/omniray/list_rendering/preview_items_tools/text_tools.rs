//! Omni-Ray right-pane preview builders for `Emoji`, `Snippet`, and `SnippetCmd` items.
//!
//! ## What This Module Owns
//! - [`render_emoji_preview`]: glyph, localized name/category, and clipboard copy action.
//! - [`render_snippet_preview`]: snippet trigger key, body, placeholder hint, and expand callback.
//! - [`render_snippet_cmd_preview`]: `;+` save / `;-` delete confirmation preview.
//! - Pure copy helper [`snippet_cmd_copy`].
//!
//! ## What This Module Does NOT Own
//! - Dispatcher routing (`super::render_preview_pane`).
//! - Action/calc/Studio previews (`actions`) or file/process previews (`system_items`).
//! - Snippet persistence or placeholder expansion logic (`callbacks::snippet_and_ocr`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::apps_and_store::{EmojiEntry, SnippetCommand, SnippetEntry};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::sanitize::{sanitize_multiline, sanitize_single_line};
use super::super::listbox_and_icons::{OmniPreviewCtx, action_footer};
use crate::state::UiEvent;

/// Build localized `(title, detail, button_label)` copy for a snippet mutation command preview.
pub(super) fn snippet_cmd_copy(
    cmd: &SnippetCommand,
    locale: UiLocale,
) -> (String, String, &'static str) {
    match (cmd, locale) {
        (SnippetCommand::Undo, loc) => (
            tr(loc, "撤销上次片段更改", "Undo last snippet edit").to_owned(),
            tr(loc, "若文件已被另行修改，将保留当前内容。", "If another editor changed the file, your current text is kept.").to_owned(),
            tr(loc, "撤销 (Enter)", "Undo (Enter)"),
        ),
        (SnippetCommand::Add { key, text }, UiLocale::ZhCn) => (
            format!("新增或更新片段：{}", sanitize_single_line(key)),
            sanitize_multiline(text),
            "立即保存 (Enter)",
        ),
        (SnippetCommand::Add { key, text }, UiLocale::EnUs) => (
            format!("Save Snippet: {}", sanitize_single_line(key)),
            sanitize_multiline(text),
            "Save Snippet (Enter)",
        ),
        (SnippetCommand::Remove { key }, UiLocale::ZhCn) => (
            format!("删除片段：{}", sanitize_single_line(key)),
            "删除后可在片段列表中撤销。" .to_string(),
            "确认删除 (Enter)",
        ),
        (SnippetCommand::Remove { key }, UiLocale::EnUs) => (
            format!("Remove Snippet: {}", sanitize_single_line(key)),
            "You can undo the deletion in the snippet list.".to_string(),
            "Remove (Enter)",
        ),
    }
}

/// Render the live preview pane for an emoji or symbol entry.
pub(super) fn render_emoji_preview(
    preview_box: &gtk4::Box,
    entry: &'static EmojiEntry,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let big = gtk4::Label::new(Some(entry.glyph));
    big.add_css_class("nd-headline");
    big.add_css_class("nd-user-content");
    big.set_halign(gtk4::Align::Start);
    big.set_margin_top(6);
    preview_box.append(&big);

    let name = match locale {
        UiLocale::ZhCn => entry.name_zh,
        UiLocale::EnUs => entry.name_en,
    };
    let cat = match locale {
        UiLocale::ZhCn => entry.category.label_zh(),
        UiLocale::EnUs => entry.category.label_en(),
    };
    let title = gtk4::Label::new(Some(name));
    title.add_css_class("nd-headline");
    title.set_halign(gtk4::Align::Start);
    preview_box.append(&title);

    let meta = gtk4::Label::new(Some(&match locale {
        UiLocale::ZhCn => format!("分类：{cat}\n提示：按回车立即复制到剪贴板"),
        UiLocale::EnUs => format!("Category: {cat}\nKeywords: {}", entry.keywords),
    }));
    meta.add_css_class("nd-code-preview");
    meta.set_xalign(0.0);
    meta.set_wrap(true);
    preview_box.append(&meta);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let copy_btn =
        gtk4::Button::with_label(tr(locale, "复制符号 (Enter)", "Copy Glyph (Enter)"));
    let glyph = entry.glyph.to_string();
    let toast_lbl = match locale {
        UiLocale::ZhCn => format!("已复制 {glyph}"),
        UiLocale::EnUs => format!("Copied {glyph}"),
    };
    let tx_c = tx.clone();
    copy_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::CopyTextAndClose {
            text: glyph.clone(),
            label: toast_lbl.clone(),
        });
    });
    preview_box.append(&action_footer(&copy_btn, None));
}

/// Render the live preview pane for a saved text snippet entry.
pub(super) fn render_snippet_preview(
    preview_box: &gtk4::Box,
    snip: &SnippetEntry,
    locale: UiLocale,
    ctx: &OmniPreviewCtx,
) {
    let hdr = gtk4::Label::new(Some(&format!(";{}", sanitize_single_line(&snip.key))));
    hdr.add_css_class("nd-headline");
    hdr.add_css_class("nd-user-content");
    hdr.set_halign(gtk4::Align::Start);
    preview_box.append(&hdr);

    let clean_body = sanitize_multiline(&snip.text);
    let body = gtk4::Label::new(Some(&clean_body));
    body.add_css_class("nd-code-preview");
    body.add_css_class("nd-user-content");
    body.set_xalign(0.0);
    body.set_wrap(true);
    body.set_vexpand(true);
    preview_box.append(&body);

    let hint = gtk4::Label::new(Some(tr(
        locale,
        "支持动态占位符：日期、时间、日期时间与剪贴板。新增请用 ;+ 键 = 内容，删除请用 ;- 键",
        "Placeholders: {{date}}, {{time}}, {{datetime}}, {{clipboard}}. Add: ;+ key = text · Remove: ;- key",
    )));
    hint.add_css_class("nd-caption");
    hint.set_wrap(true);
    hint.set_halign(gtk4::Align::Start);
    preview_box.append(&hint);

    let copy_btn = gtk4::Button::with_label(tr(
        locale,
        "展开并复制 (Enter)",
        "Expand & Copy (Enter)",
    ));
    let key_c = snip.key.clone();
    let text_c = snip.text.clone();
    let on_copy = Rc::clone(&ctx.on_snippet_copy);
    copy_btn.connect_clicked(move |_| {
        on_copy(key_c.clone(), text_c.clone());
    });
    let undo = gtk4::Button::with_label(tr(locale, "撤销上次更改", "Undo last edit"));
    let edit = Rc::clone(&ctx.on_snippet_cmd);
    undo.connect_clicked(move |_| edit(SnippetCommand::Undo));
    preview_box.append(&action_footer(&copy_btn, Some(&undo)));
}

/// Render the live preview pane for a snippet add/update or delete command.
pub(super) fn render_snippet_cmd_preview(
    preview_box: &gtk4::Box,
    cmd: &SnippetCommand,
    locale: UiLocale,
    ctx: &OmniPreviewCtx,
) {
    let (title_str, detail_str, btn_lbl) = snippet_cmd_copy(cmd, locale);
    let title = gtk4::Label::new(Some(&title_str));
    title.add_css_class("nd-headline");
    title.add_css_class("nd-user-content");
    title.set_halign(gtk4::Align::Start);
    preview_box.append(&title);

    let detail = gtk4::Label::new(Some(&detail_str));
    detail.add_css_class("nd-code-preview");
    detail.add_css_class("nd-user-content");
    detail.set_xalign(0.0);
    detail.set_wrap(true);
    preview_box.append(&detail);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let run_btn = gtk4::Button::with_label(btn_lbl);
    if matches!(cmd, SnippetCommand::Remove { .. }) {
        run_btn.add_css_class("destructive");
    }
    let cmd_c = cmd.clone();
    let on_cmd = Rc::clone(&ctx.on_snippet_cmd);
    run_btn.connect_clicked(move |_| {
        on_cmd(cmd_c.clone());
    });
    preview_box.append(&action_footer(&run_btn, None));
}
