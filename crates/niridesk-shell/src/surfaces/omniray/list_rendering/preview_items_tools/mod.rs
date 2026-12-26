//! Omni-Ray right-pane preview dispatcher (`render_preview_pane`) and submodule facade.
//!
//! ## What This Module Owns
//! - [`render_preview_pane`]: clears the preview container, renders the empty-state prompt when
//!   nothing is selected, and routes each [`OmniItem`] variant to its preview builder.
//! - Submodule routing for inline tool previews (`actions`, `text_tools`, `system_items`).
//!
//! ## What This Module Does NOT Own
//! - Media/clipboard/window previews (`super::preview_items_media`).
//! - OKLCH color swatch drawing (`super::color_swatches`).
//! - Left-pane row construction and icon caching (`super::listbox_and_icons`).
//!
//! ## Safety & Isolation Boundaries
//! - Preserves exact GTK widget append order, CSS classes (`.nd-user-content` on untrusted data),
//!   single-language `tr(locale, ...)` copy, and `Rc` callback cloning without `.unwrap()`/`expect()`.

mod actions;
mod system_items;
mod text_tools;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::StateStore;
use tokio::sync::mpsc::UnboundedSender;

use super::super::query_engine::{BoundedIconCache, OmniItem, TextureLruCache};
use super::listbox_and_icons::OmniPreviewCtx;
use super::preview_items_media::{
    render_app_preview, render_clipboard_preview, render_window_preview,
};
use crate::state::{OmniMode, UiEvent};
use crate::surfaces::clear_box_children;

/// Select the localized empty-state caption shown when no Omni-Ray item is selected.
pub(super) fn empty_state_text(mode: OmniMode, query_empty: bool, locale: UiLocale) -> &'static str {
    if query_empty {
        match mode {
            OmniMode::Calc => tr(
                locale,
                "输入算式、单位换算或色值，例如 3840/1.25、#39C5BB",
                "Type an expression, unit conversion, or color, e.g. 3840/1.25, #39C5BB",
            ),
            OmniMode::Clipboard => tr(locale, "剪贴板历史为空", "Clipboard history is empty"),
            OmniMode::Windows => tr(locale, "没有打开的窗口", "No open windows"),
            OmniMode::Apps => tr(
                locale,
                "输入关键词搜索应用与设置，输入 > 打开命令面板，或输入算式即时求值",
                "Search apps and settings, type > for command palette, or evaluate math",
            ),
        }
    } else {
        tr(
            locale,
            "无匹配条目 · 输入算式或关键词即时检索",
            "No matching items · Type keywords or a math expression",
        )
    }
}

/// Rebuild the right-hand Omni-Ray live preview pane for the currently selected item.
// Flat preview container, selection, cache, and dispatch params (11 args) avoid a single-use struct.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_preview_pane(
    preview_box: &gtk4::Box,
    selected: Option<&OmniItem>,
    store: Option<&StateStore>,
    loaded_payload: Option<&[u8]>,
    mode: OmniMode,
    query_empty: bool,
    locale: UiLocale,
    tex_cache: &Rc<RefCell<TextureLruCache>>,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) {
    clear_box_children(preview_box);

    let Some(item) = selected else {
        let empty = gtk4::Label::new(Some(empty_state_text(mode, query_empty, locale)));
        empty.add_css_class("nd-caption");
        empty.set_wrap(true);
        empty.set_vexpand(true);
        preview_box.append(&empty);
        return;
    };

    match item {
        OmniItem::App(app) => render_app_preview(preview_box, app, locale, app_icons, tx),
        OmniItem::Clipboard(clip) => render_clipboard_preview(
            preview_box,
            clip,
            store,
            loaded_payload,
            locale,
            tex_cache,
            tx,
            ctx,
        ),
        OmniItem::Window(win) => render_window_preview(preview_box, win, locale, tx),
        OmniItem::Calc(res) => actions::render_calc_preview(preview_box, res, locale, tx),
        OmniItem::OsAction(action, live_badge) => {
            actions::render_os_action_preview(preview_box, action, *live_badge, locale, app_icons, tx, ctx)
        }
        OmniItem::StudioSetting(setting) => {
            actions::render_studio_setting_preview(preview_box, setting, locale, app_icons, tx)
        }
        OmniItem::Emoji(entry) => text_tools::render_emoji_preview(preview_box, entry, locale, tx),
        OmniItem::Snippet(snip) => {
            text_tools::render_snippet_preview(preview_box, snip, locale, ctx)
        }
        OmniItem::SnippetCmd(cmd) => {
            text_tools::render_snippet_cmd_preview(preview_box, cmd, locale, ctx)
        }
        OmniItem::File(file) => system_items::render_file_preview(preview_box, file, locale, tx),
        OmniItem::Process(proc) => {
            system_items::render_process_preview(preview_box, proc, locale, ctx)
        }
    }
}
