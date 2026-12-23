//! Surface 3: `Omni-Ray` (`Mod+Space` / `Mod+V`, `namespace = "niridesk-omniray"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `760 × 480` upper-third floating command palette, Studio deep-jump launcher & clipboard deck:
//! - [`commands_catalog`]: 16 Instant OS Actions (with live state badges) + 87 Deep Studio Settings Entries (`zh_CN` & `en_US`)
//! - [`power_modes`]: Bounded async `$HOME` file quick-jump (`.`), UID-filtered `/proc` process manager (`!`), and fuzzy/acronym window scorer
//! - [`query_engine`]: `>` / `:` / `;` / `.` / `!` prefix routing + unified `.desktop` / command / calc / window / clipboard ranking & bounded caches
//! - [`list_rendering`]: Left `296px` row list + Right `440px` Live Rich Preview Pane + OKLCH color swatches
//! - This `mod.rs`: `OmniRaySurface` GTK4 Layer-Shell window, reliable focus grab, keyboard navigation, and item activation.

mod clipboard_ops;
mod commands_catalog;
mod list_rendering;
mod power_modes;
mod query_engine;
mod input_handlers;
mod preview_and_state;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{OsdPayload, RailStyle, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::apps_and_store::{
    SnippetCommand, SnippetEntry, expand_snippet_now, remove_snippet_in, snippets_config_path,
    upsert_snippet_in,
};
use niridesk_sys::db::ClipboardCategory;
use niridesk_sys::{ClipboardSummary, DesktopAppEntry, StateStore, default_state_db_path};
use tokio::sync::mpsc::UnboundedSender;

use clipboard_ops::{
    INLINE_OCR_TIMEOUT, InlineOcrError, MAX_OCR_IMAGE_BYTES, run_inline_tesseract_ocr,
};
pub use commands_catalog::audit_command_catalog_copy;
use list_rendering::{OmniPreviewCtx, populate_omni_listbox, render_preview_pane};
use power_modes::{FileSearchResult, UserProcessEntry};
use query_engine::{
    APP_ICON_CACHE_CAP, BoundedIconCache, MAX_DISPLAY_RESULTS, OmniItem, PowerPrefix,
    TextureLruCache, effective_omni_mode, filter_clipboard_summaries,
};

use crate::state::{OmniMode, ShellModel, UiEvent, now_epoch_ms};
use crate::surfaces::{
    animate_revealer_close, animate_revealer_open, init_layer_window, install_reliable_focus_grab,
    resolve_monitor_height_px, trigger_reliable_focus_grab,
};

/// Compute upper-third top margin for `Omni-Ray` proportionally to active monitor height so
/// `760×480` stays centered comfortably on `720p` laptops as well as `1440p`/`4K` displays.
pub(crate) fn compute_omniray_top_margin(monitor_height_px: i32) -> i32 {
    ((f64::from(monitor_height_px.max(600))) * 0.14)
        .round()
        .clamp(72.0, 180.0) as i32
}

type OmniRenderKey = (
    OmniMode,
    ClipboardCategory,
    String,
    u64,
    UiLocale,
    u64,
    Option<i32>,
    Option<i64>,
);
type UiChromeKey = (OmniMode, PowerPrefix, ClipboardCategory, UiLocale, i32);
type ClipSummariesCache = Rc<RefCell<Option<(u64, Vec<ClipboardSummary>)>>>;
type SelectedImageBytes = Rc<RefCell<Option<(i64, Vec<u8>)>>>;
type ProcessSignalCallback = Rc<dyn Fn(i32, String, bool)>;
type ImageOcrCallback = Rc<dyn Fn(i64)>;

const fn clipboard_category_label(cat: ClipboardCategory, loc: UiLocale) -> &'static str {
    match (cat, loc) {
        (ClipboardCategory::All, UiLocale::ZhCn) => "全部",
        (ClipboardCategory::Pinned, UiLocale::ZhCn) => "置顶",
        (ClipboardCategory::Text, UiLocale::ZhCn) => "文本",
        (ClipboardCategory::Links, UiLocale::ZhCn) => "链接",
        (ClipboardCategory::Images, UiLocale::ZhCn) => "图像",
        (ClipboardCategory::All, UiLocale::EnUs) => "All",
        (ClipboardCategory::Pinned, UiLocale::EnUs) => "Pinned",
        (ClipboardCategory::Text, UiLocale::EnUs) => "Text",
        (ClipboardCategory::Links, UiLocale::EnUs) => "Links",
        (ClipboardCategory::Images, UiLocale::EnUs) => "Images",
    }
}

pub struct OmniRaySurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    card: gtk4::Box,
    split_row: gtk4::Box,
    mode: Rc<Cell<OmniMode>>,
    mode_buttons: [gtk4::Button; 4],
    clip_category: Rc<Cell<ClipboardCategory>>,
    clip_filter_bar: gtk4::Box,
    clip_filter_buttons: [gtk4::Button; 5],
    clip_summaries_cache: ClipSummariesCache,
    selected_image_bytes: SelectedImageBytes,
    ocr_busy_clip_id: Rc<Cell<Option<i64>>>,
    ocr_gen: Rc<Cell<u64>>,
    clear_clip_btn: gtk4::Button,
    clear_clip_armed: Rc<Cell<bool>>,
    clear_clip_timer: Rc<RefCell<Option<glib::SourceId>>>,
    hint_label: gtk4::Label,
    close_btn: gtk4::Button,
    search_entry: gtk4::Entry,
    list_scroller: gtk4::ScrolledWindow,
    listbox: gtk4::ListBox,
    preview_box: gtk4::Box,
    items: Rc<RefCell<Vec<OmniItem>>>,
    locale: Rc<Cell<UiLocale>>,
    current_rail_style: Rc<Cell<RailStyle>>,
    snippets_cache: Rc<RefCell<Option<Vec<SnippetEntry>>>>,
    latest_clipboard_text: Rc<RefCell<Option<String>>>,
    file_search_gen: Arc<AtomicU64>,
    file_results: Rc<RefCell<Vec<FileSearchResult>>>,
    last_file_query: Rc<RefCell<Option<String>>>,
    proc_refresh_gen: Arc<AtomicU64>,
    proc_results: Rc<RefCell<Vec<UserProcessEntry>>>,
    proc_snapshot_at: Rc<Cell<Option<Instant>>>,
    sigkill_armed_pid: Rc<Cell<Option<i32>>>,
    sigkill_arm_timer: Rc<RefCell<Option<glib::SourceId>>>,
    preview_ctx_base: OmniPreviewCtx,
    _self_ocr_slot: Rc<RefCell<Option<ImageOcrCallback>>>,
    _self_proc_sig_slot: Rc<RefCell<Option<ProcessSignalCallback>>>,
    tex_cache: Rc<RefCell<TextureLruCache>>,
    app_icon_cache: Rc<RefCell<BoundedIconCache<gdk4::Texture>>>,
    failed_app_icons: Rc<RefCell<HashSet<String>>>,
    known_app_icons: Rc<RefCell<HashSet<String>>>,
    preview_debounce_timer: Rc<RefCell<Option<glib::SourceId>>>,
    last_render_key: Rc<RefCell<Option<OmniRenderKey>>>,
    last_ui_chrome_key: RefCell<Option<UiChromeKey>>,
    suppress_entry_signal: Rc<Cell<bool>>,
    pending_focus: Rc<Cell<bool>>,
    had_active_focus: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl OmniRaySurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("NiriDesk Omni-Ray"));
        init_layer_window(
            &window,
            "niridesk-omniray",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
            window.set_anchor(Edge::Top, true);
            window.set_margin(
                Edge::Top,
                compute_omniray_top_margin(resolve_monitor_height_px()),
            );
        }

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let revealer = gtk4::Revealer::new();
        revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 120 });
        revealer.set_reveal_child(true);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
        card.add_css_class("nd-omniray");
        let mon_w = gdk4::Display::default()
            .and_then(|d| crate::surfaces::resolve_primary_gdk_monitor(&d))
            .map(|m| m.geometry().width())
            .filter(|&w| w > 0)
            .unwrap_or(1920);
        let card_w = (mon_w - 32).clamp(320, 760);
        let card_h = (resolve_monitor_height_px() - 96).clamp(340, 480);
        card.set_size_request(card_w, card_h);
        card.set_margin_top(0);
        card.set_margin_bottom(0);
        card.set_margin_start(0);
        card.set_margin_end(0);

        let mode = Rc::new(Cell::new(OmniMode::Apps));
        let clip_category = Rc::new(Cell::new(ClipboardCategory::All));
        let clip_summaries_cache: ClipSummariesCache = Rc::new(RefCell::new(None));
        let selected_image_bytes: SelectedImageBytes = Rc::new(RefCell::new(None));
        let ocr_busy_clip_id: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(None));
        let ocr_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let last_render_key: Rc<RefCell<Option<OmniRenderKey>>> = Rc::new(RefCell::new(None));
        let locale = Rc::new(Cell::new(loc));
        let current_rail_style = Rc::new(Cell::new(model.snapshot.rail_style));
        let snippets_cache: Rc<RefCell<Option<Vec<SnippetEntry>>>> = Rc::new(RefCell::new(None));
        let latest_clipboard_text: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let file_search_gen = Arc::new(AtomicU64::new(0));
        let file_results: Rc<RefCell<Vec<FileSearchResult>>> = Rc::new(RefCell::new(Vec::new()));
        let last_file_query: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let proc_refresh_gen = Arc::new(AtomicU64::new(0));
        let proc_results: Rc<RefCell<Vec<UserProcessEntry>>> = Rc::new(RefCell::new(Vec::new()));
        let proc_snapshot_at: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let sigkill_armed_pid: Rc<Cell<Option<i32>>> = Rc::new(Cell::new(None));
        let sigkill_arm_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let items: Rc<RefCell<Vec<OmniItem>>> = Rc::new(RefCell::new(Vec::new()));
        let tex_cache = Rc::new(RefCell::new(TextureLruCache::default()));
        let app_icon_cache: Rc<RefCell<BoundedIconCache<gdk4::Texture>>> =
            Rc::new(RefCell::new(BoundedIconCache::new(APP_ICON_CACHE_CAP)));
        let known_app_icons: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
        let preview_debounce_timer: Rc<RefCell<Option<glib::SourceId>>> =
            Rc::new(RefCell::new(None));
        let suppress_entry_signal = Rc::new(Cell::new(false));
        let pending_focus = Rc::new(Cell::new(false));
        let had_active_focus = Rc::new(Cell::new(false));

        // ---------------------------------------------------------------------
        // 1. Mode Switcher Bar + Keyboard Shortcut Hints
        // ---------------------------------------------------------------------
        let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let mode_buttons = OmniMode::ALL.map(|m| {
            let btn = gtk4::Button::with_label(m.label(loc));
            btn.add_css_class("nd-chip");
            btn.set_focus_on_click(false);
            btn.set_cursor_from_name(Some("pointer"));
            let mode_tip = match (m, loc) {
                (OmniMode::Apps, UiLocale::ZhCn) => "切换到应用与快捷搜索模式 (Ctrl+1)",
                (OmniMode::Clipboard, UiLocale::ZhCn) => "切换到剪贴板历史模式 (Ctrl+2)",
                (OmniMode::Windows, UiLocale::ZhCn) => "切换到已打开窗口跳转模式 (Ctrl+3)",
                (OmniMode::Calc, UiLocale::ZhCn) => "切换到计算器与色彩转换模式 (Ctrl+4)",
                (OmniMode::Apps, UiLocale::EnUs) => "Switch to Apps & Search mode (Ctrl+1)",
                (OmniMode::Clipboard, UiLocale::EnUs) => "Switch to Clipboard History mode (Ctrl+2)",
                (OmniMode::Windows, UiLocale::EnUs) => "Switch to Open Windows mode (Ctrl+3)",
                (OmniMode::Calc, UiLocale::EnUs) => "Switch to Calculator & Color mode (Ctrl+4)",
            };
            btn.set_tooltip_text(Some(mode_tip));
            top_bar.append(&btn);
            btn
        });

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        top_bar.append(&spacer);

        let clear_clip_armed = Rc::new(Cell::new(false));
        let clear_clip_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let clear_clip_btn = gtk4::Button::with_label(tr(loc, "清理未置顶", "Clear Unpinned"));
        clear_clip_btn.add_css_class("nd-action-btn");
        clear_clip_btn.set_focus_on_click(false);
        clear_clip_btn.set_cursor_from_name(Some("pointer"));
        clear_clip_btn.set_visible(false);
        let clear_clip_tip = tr(
            loc,
            "清理所有未置顶的剪贴板记录",
            "Clear all unpinned clipboard entries",
        );
        clear_clip_btn.set_tooltip_text(Some(clear_clip_tip));
        clear_clip_btn.update_property(&[gtk4::accessible::Property::Label(clear_clip_tip)]);
        {
            let armed = Rc::clone(&clear_clip_armed);
            let timer_ref = Rc::clone(&clear_clip_timer);
            let loc_r = Rc::clone(&locale);
            let tx_c = ui_tx.clone();
            clear_clip_btn.connect_clicked(move |btn| {
                if armed.get() {
                    if let Some(src) = timer_ref.borrow_mut().take() {
                        src.remove();
                    }
                    armed.set(false);
                    btn.remove_css_class("destructive");
                    let l = loc_r.get();
                    btn.set_label(tr(l, "清理未置顶", "Clear Unpinned"));
                    let tip = tr(
                        l,
                        "清理所有未置顶的剪贴板记录",
                        "Clear all unpinned clipboard entries",
                    );
                    btn.set_tooltip_text(Some(tip));
                    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    let _ = tx_c.send(UiEvent::ClearClipboardHistory);
                } else {
                    if let Some(src) = timer_ref.borrow_mut().take() {
                        src.remove();
                    }
                    armed.set(true);
                    btn.add_css_class("destructive");
                    let l = loc_r.get();
                    btn.set_label(tr(l, "再次确认", "Confirm"));
                    let arm_tip = tr(
                        l,
                        "再次点击确认清理未置顶记录",
                        "Click again to confirm clearing unpinned items",
                    );
                    btn.set_tooltip_text(Some(arm_tip));
                    btn.update_property(&[gtk4::accessible::Property::Label(arm_tip)]);
                    let btn_c = btn.clone();
                    let armed_c = Rc::clone(&armed);
                    let timer_c = Rc::clone(&timer_ref);
                    let loc_c = Rc::clone(&loc_r);
                    let src = glib::timeout_add_local_once(Duration::from_secs(3), move || {
                        *timer_c.borrow_mut() = None;
                        armed_c.set(false);
                        btn_c.remove_css_class("destructive");
                        let l = loc_c.get();
                        btn_c.set_label(tr(l, "清理未置顶", "Clear Unpinned"));
                        let tip = tr(
                            l,
                            "清理所有未置顶的剪贴板记录",
                            "Clear all unpinned clipboard entries",
                        );
                        btn_c.set_tooltip_text(Some(tip));
                        btn_c.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    });
                    *timer_ref.borrow_mut() = Some(src);
                }
            });
        }
        top_bar.append(&clear_clip_btn);

        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("nd-icon-btn");
        close_btn.set_focus_on_click(false);
        close_btn.set_cursor_from_name(Some("pointer"));
        let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
        close_btn.set_tooltip_text(Some(close_tip));
        close_btn.update_property(&[gtk4::accessible::Property::Label(close_tip)]);
        {
            let tx = ui_tx.clone();
            close_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
            });
        }
        top_bar.append(&close_btn);
        card.append(&top_bar);

        // ---------------------------------------------------------------------
        // 2. Search Entry (mode-specific icon + IME-safe Enter activate)
        // ---------------------------------------------------------------------
        let search_entry = gtk4::Entry::new();
        search_entry.add_css_class("nd-omniray-entry");
        search_entry.set_primary_icon_name(Some(icon_for_mode(OmniMode::Apps, PowerPrefix::None)));
        search_entry.set_placeholder_text(Some(tr(
            loc,
            "搜索应用、设置与算式；前缀 > 命令  : 表情  ; 片段  . 文件  ! 进程",
            "Search apps, settings, calc; prefixes: > cmds  : emoji  ; snippets  . files  ! proc",
        )));
        card.append(&search_entry);

        // ---------------------------------------------------------------------
        // 2b. Clipboard 2.0 Category Filter Pills (shown only in Clipboard mode)
        // ---------------------------------------------------------------------
        let clip_filter_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        clip_filter_bar.set_visible(false);
        let clip_filter_buttons = ClipboardCategory::ALL.map(|cat| {
            let btn = gtk4::Button::with_label(clipboard_category_label(cat, loc));
            btn.add_css_class("nd-chip");
            if cat == ClipboardCategory::All {
                btn.add_css_class("active");
            }
            btn.set_focus_on_click(false);
            btn.set_cursor_from_name(Some("pointer"));
            btn.set_tooltip_text(Some(clipboard_category_label(cat, loc)));
            clip_filter_bar.append(&btn);
            btn
        });
        card.append(&clip_filter_bar);

        // ---------------------------------------------------------------------
        // 3. Split Body: Left List + Right Rich Preview Pane
        // ---------------------------------------------------------------------
        let split_row = gtk4::Box::new(gtk4::Orientation::Horizontal, gap);
        split_row.set_vexpand(true);

        let list_scroller = gtk4::ScrolledWindow::new();
        list_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        list_scroller.set_size_request(296, -1);
        list_scroller.set_vexpand(true);

        let listbox = gtk4::ListBox::new();
        listbox.set_selection_mode(gtk4::SelectionMode::Single);
        listbox.set_activate_on_single_click(false);
        list_scroller.set_child(Some(&listbox));

        let preview_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        preview_box.add_css_class("nd-preview-pane");
        preview_box.set_size_request(((card_w * 54) / 100).clamp(160, 412), -1);
        preview_box.set_hexpand(true);
        preview_box.set_vexpand(true);

        split_row.append(&list_scroller);
        split_row.append(&preview_box);
        card.append(&split_row);

        let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let hint_label = gtk4::Label::new(Some(tr(
            loc,
            "Ctrl+1~4 模式 · > 命令 : 表情 ; 片段 . 文件 ! 进程 · Enter 执行 · Esc 清空或关闭",
            "Ctrl+1–4 Mode · > Cmd : Emoji ; Snippet . File ! Proc · Enter Run · Esc Clear/Close",
        )));
        hint_label.add_css_class("nd-caption");
        hint_label.set_halign(gtk4::Align::Start);
        hint_label.set_hexpand(true);
        hint_label.set_ellipsize(pango::EllipsizeMode::End);
        footer_row.append(&hint_label);
        card.append(&footer_row);

        revealer.set_child(Some(&card));
        outer.append(&revealer);
        window.set_child(Some(&outer));

        install_reliable_focus_grab(&window, &search_entry, &pending_focus);

        // Auto-dismiss Omni-Ray / Clipboard if user clicks outside onto another window after focus
        // was established, and handle WM close requests safely without destroying the singleton window.
        {
            let had_focus = Rc::clone(&had_active_focus);
            let tx = ui_tx.clone();
            window.connect_is_active_notify(move |win| {
                if !win.is_visible() {
                    had_focus.set(false);
                    return;
                }
                if win.is_active() {
                    had_focus.set(true);
                } else if had_focus.replace(false) {
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::Launcher,
                        action: SurfaceAction::Close,
                    });
                }
            });
        }
        {
            let tx = ui_tx.clone();
            window.connect_close_request(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                glib::Propagation::Stop
            });
        }

        // Shared main-loop callbacks for local power-mode actions (snippets & process signaling)
        let on_snippet_copy: Rc<dyn Fn(String, String)> = {
            let clip_ref = Rc::clone(&latest_clipboard_text);
            let loc_r = Rc::clone(&locale);
            let tx_c = ui_tx.clone();
            Rc::new(move |key: String, template: String| {
                let expanded = expand_snippet_now(&template, clip_ref.borrow().as_deref());
                let label = match loc_r.get() {
                    UiLocale::ZhCn => format!("已展开并复制片段 ;{key}"),
                    UiLocale::EnUs => format!("Copied snippet ;{key}"),
                };
                let _ = tx_c.send(UiEvent::CopyTextAndClose {
                    text: expanded,
                    label,
                });
            })
        };

        let on_snippet_cmd: Rc<dyn Fn(SnippetCommand)> = {
            let cache_ref = Rc::clone(&snippets_cache);
            let loc_r = Rc::clone(&locale);
            let entry_r = search_entry.clone();
            let tx_c = ui_tx.clone();
            Rc::new(move |cmd: SnippetCommand| {
                let path = snippets_config_path();
                let l = loc_r.get();
                match cmd {
                    SnippetCommand::Add { key, text } => match upsert_snippet_in(&path, &key, &text) {
                        Ok(updated) => {
                            *cache_ref.borrow_mut() = Some(updated);
                            entry_r.set_text(";");
                            let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "emblem-ok-symbolic".to_string(),
                                label: match l {
                                    UiLocale::ZhCn => format!("已保存片段 ;{key}"),
                                    UiLocale::EnUs => format!("Saved snippet ;{key}"),
                                },
                                progress: None,
                            }));
                        }
                        Err(_) => {
                            let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "dialog-warning-symbolic".to_string(),
                                label: tr(l, "保存片段失败", "Failed to save snippet").to_string(),
                                progress: None,
                            }));
                        }
                    },
                    SnippetCommand::Remove { key } => match remove_snippet_in(&path, &key) {
                        Ok((updated, removed)) => {
                            *cache_ref.borrow_mut() = Some(updated);
                            entry_r.set_text(";");
                            let label = match (removed, l) {
                                (true, UiLocale::ZhCn) => format!("已删除片段 ;{key}"),
                                (false, UiLocale::ZhCn) => format!("未找到片段 ;{key}"),
                                (true, UiLocale::EnUs) => format!("Removed snippet ;{key}"),
                                (false, UiLocale::EnUs) => format!("Snippet not found: ;{key}"),
                            };
                            let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "user-trash-symbolic".to_string(),
                                label,
                                progress: None,
                            }));
                        }
                        Err(_) => {
                            let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "dialog-warning-symbolic".to_string(),
                                label: tr(l, "删除片段失败", "Failed to remove snippet")
                                    .to_string(),
                                progress: None,
                            }));
                        }
                    },
                }
            })
        };

        let self_ocr_slot: Rc<RefCell<Option<ImageOcrCallback>>> = Rc::new(RefCell::new(None));
        let on_image_ocr: ImageOcrCallback = {
            let ephemeral_mode = model.ephemeral;
            let busy_ref = Rc::clone(&ocr_busy_clip_id);
            let gen_ref = Rc::clone(&ocr_gen);
            let img_bytes_ref = Rc::clone(&selected_image_bytes);
            let loc_r = Rc::clone(&locale);
            let lb_r = listbox.clone();
            let items_r = Rc::clone(&items);
            let prev_r = preview_box.clone();
            let mode_r = Rc::clone(&mode);
            let entry_r = search_entry.clone();
            let tex_r = Rc::clone(&tex_cache);
            let icon_r = Rc::clone(&app_icon_cache);
            let rail_r = Rc::clone(&current_rail_style);
            let armed_r = Rc::clone(&sigkill_armed_pid);
            let on_sc = Rc::clone(&on_snippet_copy);
            let on_scmd = Rc::clone(&on_snippet_cmd);
            let tx_c = ui_tx.clone();
            let self_ocr_weak = Rc::downgrade(&self_ocr_slot);

            let cb: ImageOcrCallback = Rc::new(move |clip_id: i64| {
                if busy_ref.get().is_some() {
                    return;
                }
                let l = loc_r.get();
                let cached_bytes = img_bytes_ref
                    .borrow()
                    .as_ref()
                    .filter(|(id, _)| *id == clip_id)
                    .map(|(_, b)| b.clone());
                let this_gen = gen_ref.get().wrapping_add(1);
                gen_ref.set(this_gen);
                busy_ref.set(Some(clip_id));

                let rerender_selected = |busy_id: Option<i64>| {
                    let Some(ocr_rc) = self_ocr_weak.upgrade().and_then(|c| c.borrow().clone())
                    else {
                        return;
                    };
                    let Some(row) = lb_r.selected_row() else {
                        return;
                    };
                    let Ok(idx) = usize::try_from(row.index()) else {
                        return;
                    };
                    let borrowed = items_r.borrow();
                    let Some(item @ OmniItem::Clipboard(clip)) = borrowed.get(idx) else {
                        return;
                    };
                    if clip.id != clip_id {
                        return;
                    }
                    let ctx = OmniPreviewCtx {
                        current_rail_style: rail_r.get(),
                        sigkill_armed_pid: armed_r.get(),
                        ocr_busy_clip_id: busy_id,
                        on_snippet_copy: Rc::clone(&on_sc),
                        on_snippet_cmd: Rc::clone(&on_scmd),
                        on_process_signal: Rc::new(|_, _, _| {}),
                        on_image_ocr: ocr_rc,
                    };
                    let raw_q = entry_r.text();
                    let trimmed_q = raw_q.trim();
                    let cached_slice = img_bytes_ref
                        .borrow()
                        .as_ref()
                        .filter(|(id, _)| *id == clip_id)
                        .map(|(_, b)| b.clone());
                    render_preview_pane(
                        &prev_r,
                        Some(item),
                        None,
                        cached_slice.as_deref(),
                        effective_omni_mode(mode_r.get(), trimmed_q),
                        trimmed_q.is_empty(),
                        loc_r.get(),
                        &tex_r,
                        &icon_r.borrow(),
                        &tx_c,
                        &ctx,
                    );
                };

                rerender_selected(Some(clip_id));

                let busy_done = Rc::clone(&busy_ref);
                let gen_done = Rc::clone(&gen_ref);
                let lb_done = lb_r.clone();
                let items_done = Rc::clone(&items_r);
                let prev_done = prev_r.clone();
                let mode_done = Rc::clone(&mode_r);
                let entry_done = entry_r.clone();
                let loc_done = Rc::clone(&loc_r);
                let tex_done = Rc::clone(&tex_r);
                let icon_done = Rc::clone(&icon_r);
                let rail_done = Rc::clone(&rail_r);
                let armed_done = Rc::clone(&armed_r);
                let img_done = Rc::clone(&img_bytes_ref);
                let on_sc_done = Rc::clone(&on_sc);
                let on_scmd_done = Rc::clone(&on_scmd);
                let self_ocr_done = self_ocr_weak.clone();
                let tx_done = tx_c.clone();
                let pref_lang = if l.is_zh() { "chi_sim+eng" } else { "eng" };

                glib::spawn_future_local(async move {
                    let ocr_res = gio::spawn_blocking(move || {
                        let bytes = match cached_bytes {
                            Some(b) => b,
                            None if !ephemeral_mode => StateStore::open_wal(default_state_db_path())
                                .ok()
                                .and_then(|s| s.get_clipboard_payload(clip_id).ok().flatten())
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        if bytes.len() > MAX_OCR_IMAGE_BYTES {
                            return Err(InlineOcrError::PayloadTooLarge);
                        }
                        run_inline_tesseract_ocr(
                            &bytes,
                            Some(pref_lang),
                            None,
                            INLINE_OCR_TIMEOUT,
                        )
                    })
                    .await;

                    if gen_done.get() != this_gen {
                        return;
                    }
                    busy_done.set(None);

                    let cur_loc = loc_done.get();
                    match ocr_res {
                        Ok(Ok(outcome)) => {
                            if outcome.text.trim().is_empty() {
                                let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                    icon: "edit-find-symbolic".to_string(),
                                    label: tr(
                                        cur_loc,
                                        "未在图像中识别到文字",
                                        "No text detected in image",
                                    )
                                    .to_string(),
                                    progress: None,
                                }));
                            } else {
                                let char_cnt = outcome.text.chars().count();
                                let toast_label = match (cur_loc, outcome.truncated) {
                                    (UiLocale::ZhCn, false) => {
                                        format!("已提取并复制 {char_cnt} 字")
                                    }
                                    (UiLocale::ZhCn, true) => {
                                        format!("已提取并复制前 {char_cnt} 字")
                                    }
                                    (UiLocale::EnUs, false) => {
                                        format!("Extracted & copied {char_cnt} chars")
                                    }
                                    (UiLocale::EnUs, true) => {
                                        format!("Extracted first {char_cnt} chars")
                                    }
                                };
                                let _ = tx_done.send(UiEvent::CopyPlainText {
                                    text: outcome.text,
                                    toast_label: Some(toast_label),
                                });
                            }
                        }
                        Ok(Err(InlineOcrError::MissingTool)) => {
                            let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "dialog-warning-symbolic".to_string(),
                                label: tr(
                                    cur_loc,
                                    "未检测到 tesseract，请安装后重试",
                                    "tesseract not found — install it to enable OCR",
                                )
                                .to_string(),
                                progress: None,
                            }));
                        }
                        Ok(Err(InlineOcrError::Timeout)) => {
                            let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "dialog-warning-symbolic".to_string(),
                                label: tr(
                                    cur_loc,
                                    "文字识别超时，已中止",
                                    "Text recognition timed out",
                                )
                                .to_string(),
                                progress: None,
                            }));
                        }
                        Ok(Err(InlineOcrError::PayloadTooLarge)) => {
                            let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "dialog-warning-symbolic".to_string(),
                                label: tr(
                                    cur_loc,
                                    "图像过大，已跳过文字识别",
                                    "Image too large for inline OCR",
                                )
                                .to_string(),
                                progress: None,
                            }));
                        }
                        Ok(Err(_)) | Err(_) => {
                            let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                icon: "dialog-warning-symbolic".to_string(),
                                label: tr(
                                    cur_loc,
                                    "文字识别失败，请检查图像格式",
                                    "Text recognition failed",
                                )
                                .to_string(),
                                progress: None,
                            }));
                        }
                    }

                    if let Some(ocr_rc) = self_ocr_done.upgrade().and_then(|c| c.borrow().clone())
                        && let Some(row) = lb_done.selected_row()
                        && let Ok(idx) = usize::try_from(row.index())
                    {
                        let borrowed = items_done.borrow();
                        if let Some(item @ OmniItem::Clipboard(clip)) = borrowed.get(idx)
                            && clip.id == clip_id
                        {
                            let ctx = OmniPreviewCtx {
                                current_rail_style: rail_done.get(),
                                sigkill_armed_pid: armed_done.get(),
                                ocr_busy_clip_id: None,
                                on_snippet_copy: Rc::clone(&on_sc_done),
                                on_snippet_cmd: Rc::clone(&on_scmd_done),
                                on_process_signal: Rc::new(|_, _, _| {}),
                                on_image_ocr: ocr_rc,
                            };
                            let raw_q = entry_done.text();
                            let trimmed_q = raw_q.trim();
                            let cached_slice = img_done
                                .borrow()
                                .as_ref()
                                .filter(|(id, _)| *id == clip_id)
                                .map(|(_, b)| b.clone());
                            render_preview_pane(
                                &prev_done,
                                Some(item),
                                None,
                                cached_slice.as_deref(),
                                effective_omni_mode(mode_done.get(), trimmed_q),
                                trimmed_q.is_empty(),
                                cur_loc,
                                &tex_done,
                                &icon_done.borrow(),
                                &tx_done,
                                &ctx,
                            );
                        }
                    }
                });
            });
            *self_ocr_slot.borrow_mut() = Some(Rc::clone(&cb));
            cb
        };

        let self_proc_sig_slot: Rc<RefCell<Option<ProcessSignalCallback>>> =
            Rc::new(RefCell::new(None));
        let on_process_signal: Rc<dyn Fn(i32, String, bool)> = {
            let armed_ref = Rc::clone(&sigkill_armed_pid);
            let timer_ref = Rc::clone(&sigkill_arm_timer);
            let loc_r = Rc::clone(&locale);
            let lb_r = listbox.clone();
            let items_r = Rc::clone(&items);
            let prev_r = preview_box.clone();
            let mode_r = Rc::clone(&mode);
            let entry_r = search_entry.clone();
            let tex_r = Rc::clone(&tex_cache);
            let icon_r = Rc::clone(&app_icon_cache);
            let rail_r = Rc::clone(&current_rail_style);
            let busy_ocr_r = Rc::clone(&ocr_busy_clip_id);
            let on_ocr_r = Rc::clone(&on_image_ocr);
            let on_sc = Rc::clone(&on_snippet_copy);
            let on_scmd = Rc::clone(&on_snippet_cmd);
            let tx_c = ui_tx.clone();
            // Weak self-reference backed by `OmniRaySurface::_self_proc_sig_slot` so disarm
            // timer can re-render the preview pane without creating a strong reference cycle.
            let self_cb_weak = Rc::downgrade(&self_proc_sig_slot);

            let cb: ProcessSignalCallback = Rc::new(move |pid, name, force_sigkill| {
                let l = loc_r.get();
                if force_sigkill && armed_ref.get() != Some(pid) {
                    if let Some(src) = timer_ref.borrow_mut().take() {
                        src.remove();
                    }
                    armed_ref.set(Some(pid));
                    // Re-render current preview button immediately to show armed confirmation.
                    if let Some(self_rc) = self_cb_weak.upgrade().and_then(|c| c.borrow().clone())
                        && let Some(row) = lb_r.selected_row()
                        && let Ok(idx) = usize::try_from(row.index())
                    {
                        let ctx = OmniPreviewCtx {
                            current_rail_style: rail_r.get(),
                            sigkill_armed_pid: Some(pid),
                            ocr_busy_clip_id: busy_ocr_r.get(),
                            on_snippet_copy: Rc::clone(&on_sc),
                            on_snippet_cmd: Rc::clone(&on_scmd),
                            on_process_signal: self_rc,
                            on_image_ocr: Rc::clone(&on_ocr_r),
                        };
                        let borrowed = items_r.borrow();
                        let raw_q = entry_r.text();
                        let trimmed_q = raw_q.trim();
                        render_preview_pane(
                            &prev_r,
                            borrowed.get(idx),
                            None,
                            None,
                            effective_omni_mode(mode_r.get(), trimmed_q),
                            trimmed_q.is_empty(),
                            l,
                            &tex_r,
                            &icon_r.borrow(),
                            &tx_c,
                            &ctx,
                        );
                    }
                    let armed_c = Rc::clone(&armed_ref);
                    let timer_c = Rc::clone(&timer_ref);
                    let self_cb_disarm = self_cb_weak.clone();
                    let lb_disarm = lb_r.clone();
                    let items_disarm = Rc::clone(&items_r);
                    let prev_disarm = prev_r.clone();
                    let mode_disarm = Rc::clone(&mode_r);
                    let entry_disarm = entry_r.clone();
                    let loc_disarm = Rc::clone(&loc_r);
                    let tex_disarm = Rc::clone(&tex_r);
                    let icon_disarm = Rc::clone(&icon_r);
                    let rail_disarm = Rc::clone(&rail_r);
                    let busy_ocr_disarm = Rc::clone(&busy_ocr_r);
                    let on_ocr_disarm = Rc::clone(&on_ocr_r);
                    let on_sc_disarm = Rc::clone(&on_sc);
                    let on_scmd_disarm = Rc::clone(&on_scmd);
                    let tx_disarm = tx_c.clone();
                    let src = glib::timeout_add_local_once(Duration::from_secs(3), move || {
                        *timer_c.borrow_mut() = None;
                        if armed_c.get() == Some(pid) {
                            armed_c.set(None);
                            if let Some(self_rc) =
                                self_cb_disarm.upgrade().and_then(|c| c.borrow().clone())
                                && let Some(row) = lb_disarm.selected_row()
                                && let Ok(idx) = usize::try_from(row.index())
                            {
                                let borrowed = items_disarm.borrow();
                                if let Some(item @ OmniItem::Process(p)) = borrowed.get(idx)
                                    && p.pid == pid
                                {
                                    let ctx = OmniPreviewCtx {
                                        current_rail_style: rail_disarm.get(),
                                        sigkill_armed_pid: None,
                                        ocr_busy_clip_id: busy_ocr_disarm.get(),
                                        on_snippet_copy: Rc::clone(&on_sc_disarm),
                                        on_snippet_cmd: Rc::clone(&on_scmd_disarm),
                                        on_process_signal: self_rc,
                                        on_image_ocr: Rc::clone(&on_ocr_disarm),
                                    };
                                    let raw_q = entry_disarm.text();
                                    let trimmed_q = raw_q.trim();
                                    render_preview_pane(
                                        &prev_disarm,
                                        Some(item),
                                        None,
                                        None,
                                        effective_omni_mode(mode_disarm.get(), trimmed_q),
                                        trimmed_q.is_empty(),
                                        loc_disarm.get(),
                                        &tex_disarm,
                                        &icon_disarm.borrow(),
                                        &tx_disarm,
                                        &ctx,
                                    );
                                }
                            }
                        }
                    });
                    *timer_ref.borrow_mut() = Some(src);
                    return;
                }

                if let Some(src) = timer_ref.borrow_mut().take() {
                    src.remove();
                }
                armed_ref.set(None);

                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                let tx_done = tx_c.clone();
                let name_c = name.clone();
                glib::spawn_future_local(async move {
                    let res = gio::spawn_blocking(move || {
                        niridesk_sys::system_ops::terminate_user_process(pid, force_sigkill)
                    })
                    .await;
                    let ok = matches!(res, Ok(Ok(())));
                    let label = match (ok, force_sigkill, l) {
                        (true, false, UiLocale::ZhCn) => {
                            format!("已发送终止信号至 {name_c} ({pid})")
                        }
                        (true, true, UiLocale::ZhCn) => {
                            format!("已强制终止 {name_c} ({pid})")
                        }
                        (false, _, UiLocale::ZhCn) => {
                            format!("无法终止受保护或无权限进程 ({pid})")
                        }
                        (true, false, UiLocale::EnUs) => {
                            format!("Sent SIGTERM to {name_c} ({pid})")
                        }
                        (true, true, UiLocale::EnUs) => {
                            format!("Sent SIGKILL to {name_c} ({pid})")
                        }
                        (false, _, UiLocale::EnUs) => {
                            format!("Refused or failed to signal PID {pid}")
                        }
                    };
                    let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                        icon: if ok {
                            "utilities-system-monitor-symbolic".to_string()
                        } else {
                            "dialog-warning-symbolic".to_string()
                        },
                        label,
                        progress: None,
                    }));
                });
            });
            *self_proc_sig_slot.borrow_mut() = Some(Rc::clone(&cb));
            cb
        };

        let preview_ctx_base = OmniPreviewCtx {
            current_rail_style: current_rail_style.get(),
            sigkill_armed_pid: None,
            ocr_busy_clip_id: None,
            on_snippet_copy,
            on_snippet_cmd,
            on_process_signal,
            on_image_ocr,
        };

        // Wire Clipboard 2.0 category filter pills (0 DB queries; filters cached summaries in memory)
        for (idx, cat) in ClipboardCategory::ALL.into_iter().enumerate() {
            let cat_cell = Rc::clone(&clip_category);
            let btns = clip_filter_buttons.clone();
            let cache_rc = Rc::clone(&clip_summaries_cache);
            let render_key_rc = Rc::clone(&last_render_key);
            let lb_c = listbox.clone();
            let prev_c = preview_box.clone();
            let items_c = Rc::clone(&items);
            let entry_c = search_entry.clone();
            let loc_c = Rc::clone(&locale);
            let tex_c = Rc::clone(&tex_cache);
            let icons_c = Rc::clone(&app_icon_cache);
            let rail_c = Rc::clone(&current_rail_style);
            let armed_c = Rc::clone(&sigkill_armed_pid);
            let ocr_busy_c = Rc::clone(&ocr_busy_clip_id);
            let img_bytes_c = Rc::clone(&selected_image_bytes);
            let ctx_c = preview_ctx_base.clone();
            let tx_c = ui_tx.clone();
            clip_filter_buttons[idx].connect_clicked(move |_| {
                cat_cell.set(cat);
                for (bi, m_cat) in ClipboardCategory::ALL.into_iter().enumerate() {
                    if m_cat == cat {
                        btns[bi].add_css_class("active");
                    } else {
                        btns[bi].remove_css_class("active");
                    }
                }
                *render_key_rc.borrow_mut() = None;
                let Some((_, ref cached_rows)) = *cache_rc.borrow() else {
                    return;
                };
                let raw_q = entry_c.text();
                let q_str = raw_q.trim();
                let next_items: Vec<OmniItem> = filter_clipboard_summaries(
                    cached_rows,
                    q_str,
                    cat,
                    MAX_DISPLAY_RESULTS,
                )
                .into_iter()
                .map(OmniItem::Clipboard)
                .collect();
                let l = loc_c.get();
                let empty_apps: Vec<DesktopAppEntry> = Vec::new();
                let app_icons = icons_c.borrow();
                populate_omni_listbox(
                    &lb_c,
                    &next_items,
                    &empty_apps,
                    &app_icons,
                    l,
                    now_epoch_ms(),
                    armed_c.get(),
                    &tx_c,
                );
                *items_c.borrow_mut() = next_items;
                *img_bytes_c.borrow_mut() = None;
                let borrowed = items_c.borrow();
                if let Some(first_row) = lb_c.row_at_index(0) {
                    lb_c.select_row(Some(&first_row));
                }
                let mut ctx = ctx_c.clone();
                ctx.current_rail_style = rail_c.get();
                ctx.sigkill_armed_pid = armed_c.get();
                ctx.ocr_busy_clip_id = ocr_busy_c.get();
                render_preview_pane(
                    &prev_c,
                    borrowed.first(),
                    None,
                    None,
                    OmniMode::Clipboard,
                    q_str.is_empty(),
                    l,
                    &tex_c,
                    &app_icons,
                    &tx_c,
                    &ctx,
                );
            });
        }

        // Wire row selection -> immediate Live Preview for lightweight items (`>`, Studio settings,
        // apps, windows, calc) so clicking a preview footer button never lags behind selection, and
        // 40ms debounce only for clipboard history payloads/textures.
        {
            let listbox_c = listbox.clone();
            let items_ref = Rc::clone(&items);
            let loc_ref = Rc::clone(&locale);
            let mode_ref = Rc::clone(&mode);
            let entry_ref = search_entry.clone();
            let prev_ref = preview_box.clone();
            let cache_ref = Rc::clone(&tex_cache);
            let icon_cache_ref = Rc::clone(&app_icon_cache);
            let timer_slot = Rc::clone(&preview_debounce_timer);
            let rail_ref = Rc::clone(&current_rail_style);
            let armed_ref = Rc::clone(&sigkill_armed_pid);
            let ocr_busy_ref = Rc::clone(&ocr_busy_clip_id);
            let img_bytes_ref = Rc::clone(&selected_image_bytes);
            let ctx_base = preview_ctx_base.clone();
            let tx = ui_tx.clone();
            listbox.connect_row_selected(move |_, row| {
                if let Some(prev_src) = timer_slot.borrow_mut().take() {
                    prev_src.remove();
                }
                let idx = row.and_then(|r| usize::try_from(r.index()).ok());
                let (debounce, selected_img_id) = {
                    let borrowed = items_ref.borrow();
                    let selected = idx.and_then(|i| borrowed.get(i));
                    let img_id = match selected {
                        Some(OmniItem::Clipboard(c)) if c.mime_type.starts_with("image/") => {
                            Some(c.id)
                        }
                        _ => None,
                    };
                    (should_debounce_preview(selected), img_id)
                };
                if img_bytes_ref
                    .borrow()
                    .as_ref()
                    .is_some_and(|(id, _)| Some(*id) != selected_img_id)
                {
                    *img_bytes_ref.borrow_mut() = None;
                }
                if !debounce {
                    let borrowed = items_ref.borrow();
                    let selected = idx.and_then(|i| borrowed.get(i));
                    let raw_q = entry_ref.text();
                    let trimmed_q = raw_q.trim();
                    let eff_mode = effective_omni_mode(mode_ref.get(), trimmed_q);
                    let mut ctx = ctx_base.clone();
                    ctx.current_rail_style = rail_ref.get();
                    ctx.sigkill_armed_pid = armed_ref.get();
                    ctx.ocr_busy_clip_id = ocr_busy_ref.get();
                    render_preview_pane(
                        &prev_ref,
                        selected,
                        None,
                        None,
                        eff_mode,
                        trimmed_q.is_empty(),
                        loc_ref.get(),
                        &cache_ref,
                        &icon_cache_ref.borrow(),
                        &tx,
                        &ctx,
                    );
                    return;
                }
                let lb = listbox_c.clone();
                let items_c = Rc::clone(&items_ref);
                let loc_c = Rc::clone(&loc_ref);
                let mode_c = Rc::clone(&mode_ref);
                let entry_c = entry_ref.clone();
                let prev_c = prev_ref.clone();
                let cache_c = Rc::clone(&cache_ref);
                let icons_c = Rc::clone(&icon_cache_ref);
                let timer_c = Rc::clone(&timer_slot);
                let rail_c = Rc::clone(&rail_ref);
                let armed_c = Rc::clone(&armed_ref);
                let ocr_busy_c = Rc::clone(&ocr_busy_ref);
                let img_bytes_c = Rc::clone(&img_bytes_ref);
                let ctx_c = ctx_base.clone();
                let tx_c = tx.clone();
                let src = glib::timeout_add_local_once(Duration::from_millis(40), move || {
                    *timer_c.borrow_mut() = None;
                    let idx = lb
                        .selected_row()
                        .and_then(|r| usize::try_from(r.index()).ok());
                    let borrowed = items_c.borrow();
                    let selected = idx.and_then(|i| borrowed.get(i));
                    let raw_q = entry_c.text();
                    let trimmed_q = raw_q.trim();
                    let eff_mode = effective_omni_mode(mode_c.get(), trimmed_q);
                    let mut ctx = ctx_c.clone();
                    ctx.current_rail_style = rail_c.get();
                    ctx.sigkill_armed_pid = armed_c.get();
                    ctx.ocr_busy_clip_id = ocr_busy_c.get();
                    let cached_bytes = match selected {
                        Some(OmniItem::Clipboard(c)) => img_bytes_c
                            .borrow()
                            .as_ref()
                            .filter(|(id, _)| *id == c.id)
                            .map(|(_, b)| b.clone()),
                        _ => None,
                    };
                    render_preview_pane(
                        &prev_c,
                        selected,
                        None,
                        cached_bytes.as_deref(),
                        eff_mode,
                        trimmed_q.is_empty(),
                        loc_c.get(),
                        &cache_c,
                        &icons_c.borrow(),
                        &tx_c,
                        &ctx,
                    );
                });
                *timer_slot.borrow_mut() = Some(src);
            });
        }

        // Plain Enter via `Entry::connect_activate` runs ONLY after GTK `IMContext` finishes preedit!
        {
            let listbox_ref = listbox.clone();
            let items_ref = Rc::clone(&items);
            let loc_ref = Rc::clone(&locale);
            let rail_ref = Rc::clone(&current_rail_style);
            let ctx_base = preview_ctx_base.clone();
            let tx = ui_tx.clone();
            search_entry.connect_activate(move |_| {
                if let Some(row) = listbox_ref.selected_row()
                    && let Ok(idx) = usize::try_from(row.index())
                    && let Some(item) = items_ref.borrow().get(idx)
                {
                    let mut ctx = ctx_base.clone();
                    ctx.current_rail_style = rail_ref.get();
                    activate_omni_item(item, false, loc_ref.get(), &tx, &ctx);
                }
            });
        }

        // Single-click activates `>` OS commands and Studio settings immediately (matching Enter
        // with zero keyboard-only trap), while deduplicating immediate double-clicks.
        let recent_single_click: Rc<Cell<Option<(usize, Instant)>>> = Rc::new(Cell::new(None));
        {
            let lb_click = listbox.clone();
            let items_click = Rc::clone(&items);
            let loc_click = Rc::clone(&locale);
            let rail_click = Rc::clone(&current_rail_style);
            let ctx_click = preview_ctx_base.clone();
            let tx_click = ui_tx.clone();
            let recent_c = Rc::clone(&recent_single_click);
            let click = gtk4::GestureClick::new();
            click.set_button(1);
            click.set_propagation_phase(gtk4::PropagationPhase::Bubble);
            click.connect_released(move |_, n_press, _, y| {
                if n_press != 1 {
                    return;
                }
                let Some(row) = lb_click.row_at_y(y.round() as i32) else {
                    return;
                };
                if let Ok(idx) = usize::try_from(row.index())
                    && let Some(item) = items_click.borrow().get(idx).cloned()
                    && should_activate_row_on_single_click(&item)
                {
                    lb_click.select_row(Some(&row));
                    recent_c.set(Some((idx, Instant::now())));
                    let mut ctx = ctx_click.clone();
                    ctx.current_rail_style = rail_click.get();
                    activate_omni_item(&item, false, loc_click.get(), &tx_click, &ctx);
                }
            });
            listbox.add_controller(click);
        }

        // Double-click (or `row.activate()`) triggers primary action on any row
        {
            let items_ref = Rc::clone(&items);
            let loc_ref = Rc::clone(&locale);
            let rail_ref = Rc::clone(&current_rail_style);
            let ctx_act = preview_ctx_base.clone();
            let tx = ui_tx.clone();
            let recent_act = Rc::clone(&recent_single_click);
            listbox.connect_row_activated(move |_, row| {
                if let Ok(idx) = usize::try_from(row.index())
                    && let Some(item) = items_ref.borrow().get(idx)
                {
                    if let Some((prev_idx, ts)) = recent_act.get()
                        && prev_idx == idx
                        && ts.elapsed() < Duration::from_millis(350)
                    {
                        recent_act.set(None);
                        return;
                    }
                    let mut ctx = ctx_act.clone();
                    ctx.current_rail_style = rail_ref.get();
                    activate_omni_item(item, false, loc_ref.get(), &tx, &ctx);
                }
            });
        }

        // Mode button clicks
        for (idx, m) in OmniMode::ALL.into_iter().enumerate() {
            let tx = ui_tx.clone();
            mode_buttons[idx].connect_clicked(move |_| {
                let _ = tx.send(UiEvent::SetOmniMode(m));
            });
        }

        // Capture phase keyboard controller on window
        {
            let win_ref = window.clone();
            let listbox_ref = listbox.clone();
            let scroller_ref = list_scroller.clone();
            let entry_ref = search_entry.clone();
            let preview_ref = preview_box.clone();
            let items_ref = Rc::clone(&items);
            let mode_ref = Rc::clone(&mode);
            let loc_ref = Rc::clone(&locale);
            let rail_ref = Rc::clone(&current_rail_style);
            let armed_ref = Rc::clone(&sigkill_armed_pid);
            let file_gen_ref = Arc::clone(&file_search_gen);
            let ctx_key = preview_ctx_base.clone();
            let tx = ui_tx.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _keycode, state| {
                let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
                let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);
                let alt = state.contains(gdk4::ModifierType::ALT_MASK);

                if keyval == gdk4::Key::Escape {
                    armed_ref.set(None);
                    file_gen_ref.fetch_add(1, Ordering::Relaxed);
                    if !entry_ref.text().is_empty() {
                        entry_ref.set_text("");
                        let _ = entry_ref.grab_focus();
                        return glib::Propagation::Stop;
                    }
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::Launcher,
                        action: SurfaceAction::Close,
                    });
                    return glib::Propagation::Stop;
                }

                if let Some(target_mode) = mode_for_ctrl_shortcut(ctrl, keyval) {
                    let _ = tx.send(UiEvent::SetOmniMode(target_mode));
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Tab || keyval == gdk4::Key::ISO_Left_Tab {
                    let backward = shift || keyval == gdk4::Key::ISO_Left_Tab;
                    if !ctrl && !alt {
                        let btns = collect_focusable_buttons(&preview_ref);
                        if !btns.is_empty() {
                            let focused_idx = GtkWindowExt::focus(&win_ref).and_then(|f| {
                                btns.iter().position(|b| {
                                    f == *b.upcast_ref::<gtk4::Widget>() || f.is_ancestor(b)
                                })
                            });
                            if let Some(pos) = focused_idx {
                                // Step cleanly across all preview buttons, wrapping back to search entry.
                                if backward {
                                    if pos > 0 {
                                        let _ = btns[pos - 1].grab_focus();
                                    } else {
                                        let _ = entry_ref.grab_focus();
                                    }
                                } else if pos + 1 < btns.len() {
                                    let _ = btns[pos + 1].grab_focus();
                                } else {
                                    let _ = entry_ref.grab_focus();
                                }
                                return glib::Propagation::Stop;
                            } else if !backward {
                                let _ = btns[0].grab_focus();
                                return glib::Propagation::Stop;
                            }
                        }
                    }
                    let next_m = if backward {
                        mode_ref.get().prev()
                    } else {
                        mode_ref.get().next()
                    };
                    let _ = tx.send(UiEvent::SetOmniMode(next_m));
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Down
                    || (ctrl && (keyval == gdk4::Key::j || keyval == gdk4::Key::n))
                {
                    step_listbox_selection(
                        &listbox_ref,
                        &scroller_ref,
                        items_ref.borrow().len(),
                        1,
                    );
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Up
                    || (ctrl && (keyval == gdk4::Key::k || keyval == gdk4::Key::p || keyval == gdk4::Key::P))
                {
                    if ctrl
                        && (keyval == gdk4::Key::p || keyval == gdk4::Key::P)
                        && mode_ref.get() == OmniMode::Clipboard
                    {
                        if let Some(row) = listbox_ref.selected_row()
                            && let Ok(idx) = usize::try_from(row.index())
                            && let Some(OmniItem::Clipboard(clip)) = items_ref.borrow().get(idx)
                        {
                            let _ = tx.send(UiEvent::TogglePinClipboard {
                                row_id: clip.id,
                                pinned: !clip.pinned,
                            });
                        }
                        return glib::Propagation::Stop;
                    }
                    step_listbox_selection(
                        &listbox_ref,
                        &scroller_ref,
                        items_ref.borrow().len(),
                        -1,
                    );
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Page_Down {
                    step_listbox_selection(
                        &listbox_ref,
                        &scroller_ref,
                        items_ref.borrow().len(),
                        8,
                    );
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Page_Up {
                    step_listbox_selection(
                        &listbox_ref,
                        &scroller_ref,
                        items_ref.borrow().len(),
                        -8,
                    );
                    return glib::Propagation::Stop;
                }

                if ctrl && keyval == gdk4::Key::Home {
                    select_listbox_index(&listbox_ref, &scroller_ref, items_ref.borrow().len(), 0);
                    return glib::Propagation::Stop;
                }

                if ctrl && keyval == gdk4::Key::End {
                    let len = items_ref.borrow().len();
                    if len > 0 {
                        select_listbox_index(&listbox_ref, &scroller_ref, len, len - 1);
                    }
                    return glib::Propagation::Stop;
                }

                // Windows mode (`Ctrl+3`): `Ctrl+W` or `Delete` (at end / Shift) closes selected window
                // non-blockingly via `UiEvent::CloseWindow` (dispatched off main thread by backend).
                if mode_ref.get() == OmniMode::Windows
                    && ((ctrl && (keyval == gdk4::Key::w || keyval == gdk4::Key::W))
                        || keyval == gdk4::Key::Delete)
                {
                    let is_ctrl_w = ctrl && (keyval == gdk4::Key::w || keyval == gdk4::Key::W);
                    let at_end =
                        entry_ref.position() as usize >= entry_ref.text().chars().count();
                    if is_ctrl_w || shift || at_end {
                        if let Some(row) = listbox_ref.selected_row()
                            && let Ok(idx) = usize::try_from(row.index())
                            && let Some(OmniItem::Window(win)) = items_ref.borrow().get(idx)
                        {
                            let _ = tx.send(UiEvent::CloseWindow(win.id));
                        }
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }

                if keyval == gdk4::Key::Delete && mode_ref.get() == OmniMode::Clipboard {
                    let at_end =
                        entry_ref.position() as usize >= entry_ref.text().chars().count();
                    if shift || at_end {
                        if let Some(row) = listbox_ref.selected_row()
                            && let Ok(idx) = usize::try_from(row.index())
                            && let Some(OmniItem::Clipboard(clip)) = items_ref.borrow().get(idx)
                        {
                            let _ = tx.send(UiEvent::DeleteClipboardRow(clip.id));
                        }
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }

                if ctrl && (keyval == gdk4::Key::c || keyval == gdk4::Key::C) {
                    let has_entry_selection = entry_ref
                        .selection_bounds()
                        .is_some_and(|(start, end)| start != end);
                    if !has_entry_selection
                        && let Some(row) = listbox_ref.selected_row()
                        && let Ok(idx) = usize::try_from(row.index())
                        && let Some(OmniItem::Calc(res)) = items_ref.borrow().get(idx)
                    {
                        let item = OmniItem::Calc(res.clone());
                        let mut ctx = ctx_key.clone();
                        ctx.current_rail_style = rail_ref.get();
                        activate_omni_item(&item, false, loc_ref.get(), &tx, &ctx);
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }

                if keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter {
                    let force_secondary = should_force_secondary_activate(shift, ctrl, alt);
                    if !force_secondary
                        && (entry_ref.has_focus()
                            || GtkWindowExt::focus(&win_ref).is_some_and(|w| {
                                w.downcast_ref::<gtk4::Button>().is_some()
                                    || w.ancestor(gtk4::Button::static_type()).is_some()
                            }))
                    {
                        return glib::Propagation::Proceed;
                    }
                    if let Some(row) = listbox_ref.selected_row()
                        && let Ok(idx) = usize::try_from(row.index())
                        && let Some(item) = items_ref.borrow().get(idx)
                    {
                        let mut ctx = ctx_key.clone();
                        ctx.current_rail_style = rail_ref.get();
                        activate_omni_item(item, force_secondary, loc_ref.get(), &tx, &ctx);
                    }
                    return glib::Propagation::Stop;
                }

                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        Self {
            window,
            revealer,
            anim_gen: Rc::new(Cell::new(0)),
            card,
            split_row,
            mode,
            mode_buttons,
            clip_category,
            clip_filter_bar,
            clip_filter_buttons,
            clip_summaries_cache,
            selected_image_bytes,
            ocr_busy_clip_id,
            ocr_gen,
            clear_clip_btn,
            clear_clip_armed,
            clear_clip_timer,
            hint_label,
            close_btn,
            search_entry,
            list_scroller,
            listbox,
            preview_box,
            items,
            locale,
            current_rail_style,
            snippets_cache,
            latest_clipboard_text,
            file_search_gen,
            file_results,
            last_file_query,
            proc_refresh_gen,
            proc_results,
            proc_snapshot_at,
            sigkill_armed_pid,
            sigkill_arm_timer,
            preview_ctx_base,
            _self_ocr_slot: self_ocr_slot,
            _self_proc_sig_slot: self_proc_sig_slot,
            tex_cache,
            app_icon_cache,
            failed_app_icons: Rc::new(RefCell::new(HashSet::new())),
            known_app_icons,
            preview_debounce_timer,
            last_render_key,
            last_ui_chrome_key: RefCell::new(None),
            suppress_entry_signal,
            pending_focus,
            had_active_focus,
            ui_tx,
        }
    }

    pub fn grab_initial_focus(&self) {
        self.had_active_focus.set(false);
        trigger_reliable_focus_grab(&self.search_entry, &self.pending_focus);
    }

    /// Re-synchronize `Omni-Ray`'s top margin to the active monitor's logical height.
    pub fn sync_monitor_placement(&self) {
        if gtk4_layer_shell::is_supported() {
            self.window.set_margin(
                Edge::Top,
                compute_omniray_top_margin(resolve_monitor_height_px()),
            );
        }
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        self.sync_monitor_placement();
        animate_revealer_open(&self.revealer, 120, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        self.disarm_clear_clip();
        self.disarm_sigkill();
        self.ocr_gen.set(self.ocr_gen.get().wrapping_add(1));
        self.ocr_busy_clip_id.set(None);
        *self.selected_image_bytes.borrow_mut() = None;
        self.file_search_gen.fetch_add(1, Ordering::Relaxed);
        *self.last_file_query.borrow_mut() = None;
        self.file_results.borrow_mut().clear();
        self.proc_refresh_gen.fetch_add(1, Ordering::Relaxed);
        self.proc_snapshot_at.set(None);
        self.proc_results.borrow_mut().clear();
        animate_revealer_close(&self.revealer, 120, reduced_motion, &self.anim_gen);
    }

    fn disarm_sigkill(&self) {
        if let Some(src) = self.sigkill_arm_timer.borrow_mut().take() {
            src.remove();
        }
        self.sigkill_armed_pid.set(None);
    }

    fn disarm_clear_clip(&self) {
        if let Some(src) = self.clear_clip_timer.borrow_mut().take() {
            src.remove();
        }
        if self.clear_clip_armed.replace(false) {
            self.clear_clip_btn.remove_css_class("destructive");
            let l = self.locale.get();
            self.clear_clip_btn
                .set_label(tr(l, "清理未置顶", "Clear Unpinned"));
            let tip = tr(
                l,
                "清理所有未置顶的剪贴板记录",
                "Clear all unpinned clipboard entries",
            );
            self.clear_clip_btn.set_tooltip_text(Some(tip));
            self.clear_clip_btn
                .update_property(&[gtk4::accessible::Property::Label(tip)]);
        }
    }

    /// Connect live typing in `search_entry` to a main-loop refresh callback.
    pub fn connect_query_changed(&self, on_change: impl Fn() + 'static) {
        let sup = Rc::clone(&self.suppress_entry_signal);
        self.search_entry.connect_changed(move |_| {
            if !sup.get() {
                on_change();
            }
        });
    }

}

use input_handlers::{
    activate_omni_item, collect_focusable_buttons, icon_for_mode, select_listbox_index,
    should_activate_row_on_single_click, should_debounce_preview, step_listbox_selection,
};
#[cfg(test)]
pub(crate) use input_handlers::{
    mode_for_ctrl_shortcut, should_force_dgpu_launch, should_force_secondary_activate,
};
#[cfg(not(test))]
use input_handlers::{mode_for_ctrl_shortcut, should_force_secondary_activate};
