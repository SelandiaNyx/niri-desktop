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
    SnippetCommand, SnippetEntry, expand_snippet_now, load_snippets, remove_snippet_in,
    snippets_config_path, upsert_snippet_in,
};
use niridesk_sys::db::ClipboardCategory;
use niridesk_sys::{
    ClipboardSummary, DesktopAppEntry, GpuLaunchMode, MAX_CLIPBOARD_ENTRIES, StateStore,
    default_state_db_path,
};
use tokio::sync::mpsc::UnboundedSender;

use clipboard_ops::{
    INLINE_OCR_TIMEOUT, InlineOcrError, MAX_OCR_IMAGE_BYTES, run_inline_tesseract_ocr,
};
pub use commands_catalog::audit_command_catalog_copy;
use list_rendering::{
    OmniPreviewCtx, populate_omni_listbox, rasterize_app_icon_texture, render_preview_pane,
};
use power_modes::{
    FileSearchResult, UserProcessEntry, filter_cached_user_processes, list_user_processes,
    open_path_detached, resolve_safe_home_dir, search_home_files_bounded,
};
use query_engine::{
    APP_ICON_CACHE_CAP, BoundedIconCache, MAX_DISPLAY_RESULTS, OmniItem, PowerPrefix,
    TextureLruCache, build_omni_items_with_all, detect_power_prefix, effective_omni_mode,
    filter_clipboard_summaries,
};

use crate::state::{OmniMode, ShellModel, UiEvent, now_epoch_ms};
use crate::surfaces::{
    animate_revealer_close, animate_revealer_open, clear_box_children, init_layer_window,
    install_reliable_focus_grab, resolve_monitor_height_px, trigger_reliable_focus_grab,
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

    pub(crate) fn prewarm_app_icons(&self, apps: &[DesktopAppEntry]) {
        {
            let mut known = self.known_app_icons.borrow_mut();
            known.clear();
            for app in apps {
                if let Some(icon_name) = app.icon.as_deref()
                    && !icon_name.is_empty()
                    && !icon_name.ends_with("-symbolic")
                {
                    known.insert(icon_name.to_string());
                }
            }
        }
        let Some(display) = gdk4::Display::default() else {
            return;
        };
        let theme = gtk4::IconTheme::for_display(&display);
        let mut cache = self.app_icon_cache.borrow_mut();
        let mut failed = self.failed_app_icons.borrow_mut();
        for app in apps {
            if cache.len() >= APP_ICON_CACHE_CAP {
                break;
            }
            let Some(icon_name) = app.icon.as_deref() else {
                continue;
            };
            if icon_name.is_empty()
                || icon_name.ends_with("-symbolic")
                || cache.contains_key(icon_name)
                || failed.contains(icon_name)
            {
                continue;
            }
            if let Some(tex) = rasterize_app_icon_texture(&theme, icon_name) {
                cache.insert(icon_name.to_string(), tex);
            } else if failed.len() < 512 {
                failed.insert(icon_name.to_string());
            }
        }
    }

    /// Lazily rasterize at most a tiny slice of icons per GLib idle tick so first-open
    /// `refresh_results` never stalls the GTK4 main loop decoding dozens of SVGs synchronously.
    fn schedule_lazy_icons_for_items(&self, items: &[OmniItem]) {
        let mut missing: Vec<String> = Vec::new();
        {
            let cache = self.app_icon_cache.borrow();
            if cache.len() >= APP_ICON_CACHE_CAP {
                return;
            }
            let failed = self.failed_app_icons.borrow();
            let mut seen: HashSet<&str> = HashSet::new();
            for item in items {
                let OmniItem::App(app) = item else {
                    continue;
                };
                let Some(icon_name) = app.icon.as_deref() else {
                    continue;
                };
                if icon_name.is_empty()
                    || icon_name.ends_with("-symbolic")
                    || cache.contains_key(icon_name)
                    || failed.contains(icon_name)
                    || !seen.insert(icon_name)
                {
                    continue;
                }
                missing.push(icon_name.to_string());
                if cache.len() + missing.len() >= APP_ICON_CACHE_CAP {
                    break;
                }
            }
        }
        if missing.is_empty() {
            return;
        }
        let mut queue = std::collections::VecDeque::from(missing);
        let cache_rc = Rc::clone(&self.app_icon_cache);
        let failed_rc = Rc::clone(&self.failed_app_icons);
        glib::idle_add_local(move || {
            let Some(display) = gdk4::Display::default() else {
                return glib::ControlFlow::Break;
            };
            let theme = gtk4::IconTheme::for_display(&display);
            let mut cache = cache_rc.borrow_mut();
            let mut failed = failed_rc.borrow_mut();
            for _ in 0..2 {
                if cache.len() >= APP_ICON_CACHE_CAP {
                    return glib::ControlFlow::Break;
                }
                let Some(icon_name) = queue.pop_front() else {
                    return glib::ControlFlow::Break;
                };
                if cache.contains_key(&icon_name) || failed.contains(&icon_name) {
                    continue;
                }
                if let Some(tex) = rasterize_app_icon_texture(&theme, &icon_name) {
                    cache.insert(icon_name, tex);
                } else if failed.len() < 512 {
                    failed.insert(icon_name);
                }
            }
            if queue.is_empty() || cache.len() >= APP_ICON_CACHE_CAP {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    /// Synchronize cached desktop app icons when `DesktopAppsUpdated` arrives dynamically
    /// (e.g. after `pacman -S` / Flatpak install/removal), pruning uninstalled icons without
    /// eagerly rasterizing icons offscreen before Omni-Ray is opened.
    pub(crate) fn sync_desktop_apps_icons(&self, apps: &[DesktopAppEntry]) {
        let mut active_set: HashSet<&str> = HashSet::new();
        let mut active_ordered: Vec<&str> = Vec::new();
        for app in apps {
            if let Some(icon_name) = app.icon.as_deref()
                && !icon_name.is_empty()
                && !icon_name.ends_with("-symbolic")
                && active_set.insert(icon_name)
            {
                active_ordered.push(icon_name);
            }
        }

        {
            let mut known = self.known_app_icons.borrow_mut();
            known.clear();
            for k in &active_ordered {
                known.insert((*k).to_string());
            }
        }

        {
            let mut cache = self.app_icon_cache.borrow_mut();
            let mut failed = self.failed_app_icons.borrow_mut();
            cache.retain_active(&active_set);
            failed.retain(|k| active_set.contains(k.as_str()));
        }
        self.invalidate_render_cache();
    }

    pub(crate) fn invalidate_render_cache(&self) {
        *self.last_render_key.borrow_mut() = None;
    }

    pub fn clear_transient_caches(&self) {
        self.disarm_sigkill();
        self.ocr_gen.set(self.ocr_gen.get().wrapping_add(1));
        self.ocr_busy_clip_id.set(None);
        *self.selected_image_bytes.borrow_mut() = None;
        *self.clip_summaries_cache.borrow_mut() = None;
        self.file_search_gen.fetch_add(1, Ordering::Relaxed);
        *self.last_file_query.borrow_mut() = None;
        self.file_results.borrow_mut().clear();
        self.proc_refresh_gen.fetch_add(1, Ordering::Relaxed);
        self.proc_snapshot_at.set(None);
        self.proc_results.borrow_mut().clear();
        *self.snippets_cache.borrow_mut() = None;
        *self.latest_clipboard_text.borrow_mut() = None;
        self.tex_cache.borrow_mut().entries.clear();
        clear_box_children(&self.preview_box);
        *self.last_render_key.borrow_mut() = None;
    }

    pub fn current_mode(&self) -> OmniMode {
        self.mode.get()
    }

    pub fn set_mode_and_reset_query(&self, new_mode: OmniMode, reset_query: bool) {
        self.mode.set(new_mode);
        self.search_entry
            .set_primary_icon_name(Some(icon_for_mode(new_mode, PowerPrefix::None)));
        for (i, m) in OmniMode::ALL.into_iter().enumerate() {
            if m == new_mode {
                self.mode_buttons[i].add_css_class("active");
            } else {
                self.mode_buttons[i].remove_css_class("active");
            }
        }
        self.clear_clip_btn
            .set_visible(new_mode == OmniMode::Clipboard);
        self.clip_filter_bar
            .set_visible(new_mode == OmniMode::Clipboard);
        if reset_query && new_mode == OmniMode::Clipboard {
            self.clip_category.set(ClipboardCategory::All);
            for (i, cat) in ClipboardCategory::ALL.into_iter().enumerate() {
                if cat == ClipboardCategory::All {
                    self.clip_filter_buttons[i].add_css_class("active");
                } else {
                    self.clip_filter_buttons[i].remove_css_class("active");
                }
            }
        }
        if reset_query || new_mode != OmniMode::Clipboard {
            self.disarm_clear_clip();
        }
        if reset_query {
            self.suppress_entry_signal.set(true);
            self.search_entry.set_text("");
            self.suppress_entry_signal.set(false);
        }
        self.grab_initial_focus();
    }

    pub fn set_query(&self, query: &str, model: &ShellModel) {
        self.suppress_entry_signal.set(true);
        self.search_entry.set_text(query);
        self.suppress_entry_signal.set(false);
        self.refresh_results(model);
    }

    /// Switch Omni-Ray straight into the live Windows switcher view and refresh results.
    pub fn open_windows_mode(&self, model: &ShellModel) {
        self.set_mode_and_reset_query(OmniMode::Windows, true);
        self.refresh_results(model);
        self.grab_initial_focus();
    }

    /// Switch Omni-Ray straight into the `>` Command Palette prefix with cursor at end.
    pub fn open_command_palette_mode(&self, model: &ShellModel) {
        self.set_mode_and_reset_query(OmniMode::Apps, false);
        self.set_query("> ", model);
        self.search_entry.set_position(-1);
        self.grab_initial_focus();
    }

    /// Refresh results & preview pane from `ShellModel` according to current `mode`, `locale`, and `search_entry` text.
    pub fn refresh_results(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.current_rail_style.set(model.snapshot.rail_style);

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let query = self.search_entry.text();
        let q_str = query.as_str().trim();
        let active_mode = effective_omni_mode(self.mode.get(), q_str);
        let prefix = detect_power_prefix(active_mode, q_str);

        if prefix != PowerPrefix::Process {
            self.disarm_sigkill();
        }
        if prefix == PowerPrefix::Snippet {
            if self.snippets_cache.borrow().is_none() {
                *self.snippets_cache.borrow_mut() = Some(load_snippets());
            }
            let clip_text = model
                .store
                .search_clipboard_summaries("", 1)
                .ok()
                .and_then(|rows| rows.into_iter().next())
                .and_then(|row| {
                    if row.mime_type.starts_with("text/") {
                        model
                            .store
                            .get_clipboard_payload(row.id)
                            .ok()
                            .flatten()
                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                            .or(row.text_preview)
                    } else {
                        None
                    }
                });
            *self.latest_clipboard_text.borrow_mut() = clip_text;
        }
        if prefix == PowerPrefix::File {
            let file_q = q_str.trim_start_matches('.').trim().to_string();
            let needs_scan = self.last_file_query.borrow().as_deref() != Some(file_q.as_str());
            if needs_scan {
                *self.last_file_query.borrow_mut() = Some(file_q.clone());
                let this_gen = self.file_search_gen.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(home) = resolve_safe_home_dir() {
                    let gen_arc = Arc::clone(&self.file_search_gen);
                    let results_rc = Rc::clone(&self.file_results);
                    let lb_rc = self.listbox.clone();
                    let items_rc = Rc::clone(&self.items);
                    let prev_rc = self.preview_box.clone();
                    let loc_rc = Rc::clone(&self.locale);
                    let tex_rc = Rc::clone(&self.tex_cache);
                    let icons_rc = Rc::clone(&self.app_icon_cache);
                    let entry_rc = self.search_entry.clone();
                    let mode_rc = Rc::clone(&self.mode);
                    let rail_rc = Rc::clone(&self.current_rail_style);
                    let armed_rc = Rc::clone(&self.sigkill_armed_pid);
                    let ctx_base = self.preview_ctx_base.clone();
                    let tx_c = self.ui_tx.clone();
                    let apps_empty: Vec<DesktopAppEntry> = Vec::new();
                    glib::spawn_future_local(async move {
                        let gen_bg = Arc::clone(&gen_arc);
                        let hits = gio::spawn_blocking(move || {
                            search_home_files_bounded(
                                &home,
                                &file_q,
                                &gen_bg,
                                this_gen,
                                MAX_DISPLAY_RESULTS,
                            )
                        })
                        .await
                        .unwrap_or_default();
                        if gen_arc.load(Ordering::Relaxed) != this_gen {
                            return;
                        }
                        *results_rc.borrow_mut() = hits.clone();
                        let next_items: Vec<OmniItem> =
                            hits.into_iter().map(OmniItem::File).collect();
                        let l = loc_rc.get();
                        let app_icons = icons_rc.borrow();
                        populate_omni_listbox(
                            &lb_rc,
                            &next_items,
                            &apps_empty,
                            &app_icons,
                            l,
                            now_epoch_ms(),
                            armed_rc.get(),
                            &tx_c,
                        );
                        *items_rc.borrow_mut() = next_items;
                        if let Some(first_row) = lb_rc.row_at_index(0) {
                            lb_rc.select_row(Some(&first_row));
                        }
                        let mut ctx = ctx_base;
                        ctx.current_rail_style = rail_rc.get();
                        ctx.sigkill_armed_pid = armed_rc.get();
                        let borrowed = items_rc.borrow();
                        let raw_q = entry_rc.text();
                        let trimmed_q = raw_q.trim();
                        render_preview_pane(
                            &prev_rc,
                            borrowed.first(),
                            None,
                            None,
                            effective_omni_mode(mode_rc.get(), trimmed_q),
                            trimmed_q.is_empty(),
                            l,
                            &tex_rc,
                            &app_icons,
                            &tx_c,
                            &ctx,
                        );
                    });
                } else {
                    self.file_results.borrow_mut().clear();
                }
            }
        } else if self.last_file_query.borrow().is_some() {
            self.file_search_gen.fetch_add(1, Ordering::Relaxed);
            *self.last_file_query.borrow_mut() = None;
            self.file_results.borrow_mut().clear();
        }

        if prefix == PowerPrefix::Process {
            let stale = self
                .proc_snapshot_at
                .get()
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
            if stale {
                let this_gen = self.proc_refresh_gen.fetch_add(1, Ordering::Relaxed) + 1;
                let gen_arc = Arc::clone(&self.proc_refresh_gen);
                let proc_rc = Rc::clone(&self.proc_results);
                let at_rc = Rc::clone(&self.proc_snapshot_at);
                let lb_rc = self.listbox.clone();
                let items_rc = Rc::clone(&self.items);
                let prev_rc = self.preview_box.clone();
                let loc_rc = Rc::clone(&self.locale);
                let tex_rc = Rc::clone(&self.tex_cache);
                let icons_rc = Rc::clone(&self.app_icon_cache);
                let entry_rc = self.search_entry.clone();
                let mode_rc = Rc::clone(&self.mode);
                let rail_rc = Rc::clone(&self.current_rail_style);
                let armed_rc = Rc::clone(&self.sigkill_armed_pid);
                let ctx_base = self.preview_ctx_base.clone();
                let tx_c = self.ui_tx.clone();
                let apps_empty: Vec<DesktopAppEntry> = Vec::new();
                glib::spawn_future_local(async move {
                    let snapshot = gio::spawn_blocking(|| list_user_processes("", usize::MAX))
                        .await
                        .unwrap_or_default();
                    if gen_arc.load(Ordering::Relaxed) != this_gen {
                        return;
                    }
                    at_rc.set(Some(Instant::now()));
                    *proc_rc.borrow_mut() = snapshot;
                    let raw_q = entry_rc.text();
                    let trimmed_q = raw_q.trim();
                    let cur_mode = effective_omni_mode(mode_rc.get(), trimmed_q);
                    if detect_power_prefix(cur_mode, trimmed_q) != PowerPrefix::Process {
                        return;
                    }
                    let proc_q = trimmed_q.trim_start_matches('!').trim();
                    let next_items: Vec<OmniItem> = {
                        let cached = proc_rc.borrow();
                        filter_cached_user_processes(&cached, proc_q, MAX_DISPLAY_RESULTS)
                            .into_iter()
                            .map(OmniItem::Process)
                            .collect()
                    };
                    let l = loc_rc.get();
                    let app_icons = icons_rc.borrow();
                    populate_omni_listbox(
                        &lb_rc,
                        &next_items,
                        &apps_empty,
                        &app_icons,
                        l,
                        now_epoch_ms(),
                        armed_rc.get(),
                        &tx_c,
                    );
                    *items_rc.borrow_mut() = next_items;
                    if let Some(first_row) = lb_rc.row_at_index(0) {
                        lb_rc.select_row(Some(&first_row));
                    }
                    let mut ctx = ctx_base;
                    ctx.current_rail_style = rail_rc.get();
                    ctx.sigkill_armed_pid = armed_rc.get();
                    let borrowed = items_rc.borrow();
                    render_preview_pane(
                        &prev_rc,
                        borrowed.first(),
                        None,
                        None,
                        cur_mode,
                        trimmed_q.is_empty(),
                        l,
                        &tex_rc,
                        &app_icons,
                        &tx_c,
                        &ctx,
                    );
                });
            }
        }

        let clip_cat = self.clip_category.get();
        let chrome_key = (active_mode, prefix, clip_cat, loc, gap);
        if *self.last_ui_chrome_key.borrow() != Some(chrome_key) {
            *self.last_ui_chrome_key.borrow_mut() = Some(chrome_key);
            self.card.set_spacing(gap);
            self.card.set_margin_top(0);
            self.card.set_margin_bottom(0);
            self.card.set_margin_start(0);
            self.card.set_margin_end(0);
            self.split_row.set_spacing(gap);

            self.window.set_title(Some("NiriDesk Omni-Ray"));
            self.search_entry
                .set_primary_icon_name(Some(icon_for_mode(active_mode, prefix)));
            for (i, m) in OmniMode::ALL.into_iter().enumerate() {
                self.mode_buttons[i].set_label(m.label(loc));
                let mode_tip = format!("{} (Ctrl+{})", m.label(loc), i + 1);
                self.mode_buttons[i].set_tooltip_text(Some(&mode_tip));
                if m == active_mode {
                    self.mode_buttons[i].add_css_class("active");
                } else {
                    self.mode_buttons[i].remove_css_class("active");
                }
            }
            self.clip_filter_bar
                .set_visible(active_mode == OmniMode::Clipboard);
            for (i, cat) in ClipboardCategory::ALL.into_iter().enumerate() {
                let lbl = clipboard_category_label(cat, loc);
                self.clip_filter_buttons[i].set_label(lbl);
                self.clip_filter_buttons[i].set_tooltip_text(Some(lbl));
                if cat == clip_cat {
                    self.clip_filter_buttons[i].add_css_class("active");
                } else {
                    self.clip_filter_buttons[i].remove_css_class("active");
                }
            }
            self.hint_label.set_text(if active_mode == OmniMode::Clipboard {
                tr(
                    loc,
                    "Ctrl+P 置顶 · Del 删除 · Enter 自动粘贴 · Shift+Enter 仅复制 · Esc 清空或关闭",
                    "Ctrl+P Pin · Del Delete · Enter Auto-Paste · Shift+Enter Copy · Esc Clear/Close",
                )
            } else {
                tr(
                    loc,
                    "Ctrl+1~4 模式 · > 命令 : 表情 ; 片段 . 文件 ! 进程 · Enter 执行 · Esc 清空或关闭",
                    "Ctrl+1–4 Mode · > Cmd : Emoji ; Snippet . File ! Proc · Enter Run · Esc Clear/Close",
                )
            });
            let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
            self.close_btn.set_tooltip_text(Some(close_tip));
            self.close_btn
                .update_property(&[gtk4::accessible::Property::Label(close_tip)]);
            self.clear_clip_btn
                .set_visible(active_mode == OmniMode::Clipboard);
            if !self.clear_clip_armed.get() {
                self.clear_clip_btn
                    .set_label(tr(loc, "清理未置顶", "Clear Unpinned"));
                let clear_tip = tr(
                    loc,
                    "清理所有未置顶的剪贴板记录",
                    "Clear all unpinned clipboard entries",
                );
                self.clear_clip_btn.set_tooltip_text(Some(clear_tip));
                self.clear_clip_btn
                    .update_property(&[gtk4::accessible::Property::Label(clear_tip)]);
            }
            self.search_entry.set_placeholder_text(Some(if active_mode == OmniMode::Clipboard {
                tr(
                    loc,
                    "按内容或类型筛选剪贴板历史；点击上方标签切换分类",
                    "Filter clipboard history by text or MIME; click pills to switch category",
                )
            } else {
                tr(
                    loc,
                    "搜索应用、设置与算式；前缀 > 命令  : 表情  ; 片段  . 文件  ! 进程",
                    "Search apps, settings, calc; prefixes: > cmds  : emoji  ; snippets  . files  ! proc",
                )
            }));
        }

        let file_gen = self.file_search_gen.load(Ordering::Relaxed);
        let armed_pid = self.sigkill_armed_pid.get();
        let ocr_busy = self.ocr_busy_clip_id.get();
        let next_key = (
            active_mode,
            clip_cat,
            q_str.to_string(),
            model.omni_data_gen,
            loc,
            file_gen,
            armed_pid,
            ocr_busy,
        );
        let prev_key = self.last_render_key.borrow().clone();
        if prev_key.as_ref() == Some(&next_key) {
            if self.listbox.selected_row().is_none()
                && let Some(first_row) = self.listbox.row_at_index(0)
            {
                self.listbox.select_row(Some(&first_row));
            }
            return;
        }
        let preserve_pos = prev_key
            .as_ref()
            .is_some_and(|(m, c, q, _, _, _, _, _)| *m == active_mode && *c == clip_cat && q == q_str);
        let prev_idx = self
            .listbox
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok());
        let prev_clip_id = if preserve_pos && active_mode == OmniMode::Clipboard {
            prev_idx.and_then(|i| match self.items.borrow().get(i) {
                Some(OmniItem::Clipboard(c)) => Some(c.id),
                _ => None,
            })
        } else {
            None
        };
        let prev_scroll = self.list_scroller.vadjustment().value();
        *self.last_render_key.borrow_mut() = Some(next_key);

        // Refresh the lightweight metadata cache ONLY when `model.omni_data_gen` changed so typing
        // and pill clicks in Clipboard mode issue ZERO extra SQLite queries!
        if active_mode == OmniMode::Clipboard {
            let needs_reload = self
                .clip_summaries_cache
                .borrow()
                .as_ref()
                .is_none_or(|(data_gen, _)| *data_gen != model.omni_data_gen);
            if needs_reload {
                let rows = model
                    .store
                    .recent_clipboard_summaries(MAX_CLIPBOARD_ENTRIES)
                    .unwrap_or_default();
                *self.clip_summaries_cache.borrow_mut() = Some((model.omni_data_gen, rows));
            }
        }

        let snippets_borrow = self.snippets_cache.borrow();
        let snippets_slice = snippets_borrow.as_deref().unwrap_or(&[]);
        let file_borrow = self.file_results.borrow();
        let proc_borrow = self.proc_results.borrow();
        let clip_cache_borrow = self.clip_summaries_cache.borrow();
        let cached_clip_slice = clip_cache_borrow
            .as_ref()
            .map(|(_, rows)| rows.as_slice());
        let next_items = build_omni_items_with_all(
            model,
            active_mode,
            q_str,
            snippets_slice,
            &file_borrow,
            &proc_borrow,
            clip_cat,
            cached_clip_slice,
        );
        drop(clip_cache_borrow);
        drop(proc_borrow);
        drop(file_borrow);
        drop(snippets_borrow);
        self.schedule_lazy_icons_for_items(&next_items);
        let now_ms = now_epoch_ms();
        let app_icons = self.app_icon_cache.borrow();
        populate_omni_listbox(
            &self.listbox,
            &next_items,
            &model.desktop_apps,
            &app_icons,
            loc,
            now_ms,
            armed_pid,
            &self.ui_tx,
        );

        *self.items.borrow_mut() = next_items;

        let mut ctx = self.preview_ctx_base.clone();
        ctx.current_rail_style = self.current_rail_style.get();
        ctx.sigkill_armed_pid = armed_pid;
        ctx.ocr_busy_clip_id = ocr_busy;

        let target_idx = if let Some(cid) = prev_clip_id {
            self.items
                .borrow()
                .iter()
                .position(|it| matches!(it, OmniItem::Clipboard(c) if c.id == cid))
                .unwrap_or_else(|| prev_idx.unwrap_or(0))
        } else if preserve_pos {
            prev_idx.unwrap_or(0)
        } else {
            0
        };
        let total = self.items.borrow().len();
        if total > 0 {
            let clamped_idx = target_idx.min(total - 1);
            if let Some(target_row) = self.listbox.row_at_index(clamped_idx as i32) {
                self.listbox.select_row(Some(&target_row));
            }
            if preserve_pos && prev_clip_id.is_none() {
                let sc = self.list_scroller.clone();
                glib::idle_add_local_once(move || {
                    let adj = sc.vadjustment();
                    let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
                    adj.set_value(prev_scroll.clamp(adj.lower(), max_v));
                });
            }
            if let Some(prev_src) = self.preview_debounce_timer.borrow_mut().take() {
                prev_src.remove();
            }
            let items_b = self.items.borrow();
            let cached_img_bytes = match items_b.get(clamped_idx) {
                Some(OmniItem::Clipboard(c)) => self
                    .selected_image_bytes
                    .borrow()
                    .as_ref()
                    .filter(|(id, _)| *id == c.id)
                    .map(|(_, b)| b.clone()),
                _ => None,
            };
            render_preview_pane(
                &self.preview_box,
                items_b.get(clamped_idx),
                None,
                cached_img_bytes.as_deref(),
                active_mode,
                q_str.is_empty(),
                loc,
                &self.tex_cache,
                &app_icons,
                &self.ui_tx,
                &ctx,
            );
        } else {
            *self.selected_image_bytes.borrow_mut() = None;
            if let Some(prev_src) = self.preview_debounce_timer.borrow_mut().take() {
                prev_src.remove();
            }
            render_preview_pane(
                &self.preview_box,
                None,
                None,
                None,
                active_mode,
                q_str.is_empty(),
                loc,
                &self.tex_cache,
                &app_icons,
                &self.ui_tx,
                &ctx,
            );
        }
    }

    pub fn apply_loaded_clipboard_preview(&self, row_id: i64, payload: &[u8], model: &ShellModel) {
        let loc = model.locale();
        let idx = self
            .listbox
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok());
        let items_b = self.items.borrow();
        let Some(selected @ OmniItem::Clipboard(clip)) = idx.and_then(|i| items_b.get(i)) else {
            return;
        };
        if clip.id != row_id {
            return;
        }
        if clip.mime_type.starts_with("image/") && payload.len() <= MAX_OCR_IMAGE_BYTES {
            *self.selected_image_bytes.borrow_mut() = Some((row_id, payload.to_vec()));
        }
        let q_empty = self.search_entry.text().trim().is_empty();
        let eff_mode = effective_omni_mode(self.mode.get(), self.search_entry.text().trim());
        let mut ctx = self.preview_ctx_base.clone();
        ctx.current_rail_style = self.current_rail_style.get();
        ctx.sigkill_armed_pid = self.sigkill_armed_pid.get();
        ctx.ocr_busy_clip_id = self.ocr_busy_clip_id.get();
        render_preview_pane(
            &self.preview_box,
            Some(selected),
            None,
            Some(payload),
            eff_mode,
            q_empty,
            loc,
            &self.tex_cache,
            &self.app_icon_cache.borrow(),
            &self.ui_tx,
            &ctx,
        );
    }

    pub fn handle_synthetic_key(&self, keyval: u32, modifiers: u32, model: &ShellModel) -> bool {
        let ctrl = (modifiers & 4) != 0;
        let shift = (modifiers & 1) != 0;
        match keyval {
            0xff1b => {
                return true;
            }
            0xff09 | 0xfe20 => {
                let next_m = if shift || keyval == 0xfe20 {
                    self.mode.get().prev()
                } else {
                    self.mode.get().next()
                };
                self.mode.set(next_m);
                self.refresh_results(model);
            }
            0xff52 => {
                step_listbox_selection(
                    &self.listbox,
                    &self.list_scroller,
                    self.items.borrow().len(),
                    -1,
                );
            }
            0xff54 => {
                step_listbox_selection(
                    &self.listbox,
                    &self.list_scroller,
                    self.items.borrow().len(),
                    1,
                );
            }
            0xff08 => {
                let mut cur = self.search_entry.text().to_string();
                cur.pop();
                self.suppress_entry_signal.set(true);
                self.search_entry.set_text(&cur);
                self.suppress_entry_signal.set(false);
                self.refresh_results(model);
            }
            cp if !ctrl => {
                let decoded = if (0x0100_0000..=0x0110_ffff).contains(&cp) {
                    char::from_u32(cp - 0x0100_0000)
                } else if (0x20..=0x7e).contains(&cp) || (0x4e00..=0x9fff).contains(&cp) {
                    char::from_u32(cp)
                } else {
                    None
                };
                if let Some(ch) = decoded {
                    let mut cur = self.search_entry.text().to_string();
                    if cur.chars().count() >= 32 {
                        cur.clear();
                    }
                    cur.push(ch);
                    self.suppress_entry_signal.set(true);
                    self.search_entry.set_text(&cur);
                    self.suppress_entry_signal.set(false);
                    self.refresh_results(model);
                }
            }
            _ => {}
        }
        false
    }

    pub fn handle_synthetic_scroll(&self, dy: f64) {
        if !dy.is_finite() {
            return;
        }
        let adj = self.list_scroller.vadjustment();
        let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
        adj.set_value((adj.value() - dy).clamp(adj.lower(), max_v));
    }
}

const fn icon_for_mode(mode: OmniMode, prefix: PowerPrefix) -> &'static str {
    if let Some(ic) = prefix.icon_name() {
        return ic;
    }
    match mode {
        OmniMode::Apps => "system-search-symbolic",
        OmniMode::Clipboard => "edit-paste-symbolic",
        OmniMode::Windows => "preferences-system-windows-symbolic",
        OmniMode::Calc => "accessories-calculator-symbolic",
    }
}

pub(crate) const fn should_force_secondary_activate(
    shift: bool,
    ctrl: bool,
    alt: bool,
) -> bool {
    shift || ctrl || alt
}

pub(crate) const fn should_force_dgpu_launch(
    mode: OmniMode,
    shift: bool,
    ctrl: bool,
    alt: bool,
) -> bool {
    matches!(mode, OmniMode::Apps) && should_force_secondary_activate(shift, ctrl, alt)
}

pub(crate) fn mode_for_ctrl_shortcut(ctrl: bool, keyval: gdk4::Key) -> Option<OmniMode> {
    if !ctrl {
        return None;
    }
    match keyval {
        gdk4::Key::_1 | gdk4::Key::KP_1 => Some(OmniMode::Apps),
        gdk4::Key::_2 | gdk4::Key::KP_2 => Some(OmniMode::Clipboard),
        gdk4::Key::_3 | gdk4::Key::KP_3 => Some(OmniMode::Windows),
        gdk4::Key::_4 | gdk4::Key::KP_4 => Some(OmniMode::Calc),
        _ => None,
    }
}

fn select_listbox_index(
    listbox: &gtk4::ListBox,
    scroller: &gtk4::ScrolledWindow,
    total: usize,
    idx: usize,
) {
    if total == 0 || idx >= total {
        return;
    }
    if let Some(row) = listbox.row_at_index(idx as i32) {
        listbox.select_row(Some(&row));
        let adj = scroller.vadjustment();
        let page = adj.page_size();
        let max_v = (adj.upper() - page).max(adj.lower());
        if let Some(bounds) = row.compute_bounds(listbox) {
            let top = f64::from(bounds.y());
            let bottom = top + f64::from(bounds.height());
            let val = adj.value();
            if top < val {
                adj.set_value(top.clamp(adj.lower(), max_v));
            } else if bottom > val + page && page > 0.0 {
                adj.set_value((bottom - page + 6.0).clamp(adj.lower(), max_v));
            }
        }
    }
}

fn step_listbox_selection(
    listbox: &gtk4::ListBox,
    scroller: &gtk4::ScrolledWindow,
    total: usize,
    delta: i32,
) {
    if total == 0 {
        return;
    }
    let cur = listbox.selected_row().map_or(0_i32, |r| r.index().max(0));
    let next = (cur + delta).rem_euclid(total as i32) as usize;
    select_listbox_index(listbox, scroller, total, next);
}

fn should_activate_row_on_single_click(item: &OmniItem) -> bool {
    matches!(
        item,
        OmniItem::OsAction(_, _) | OmniItem::StudioSetting(_) | OmniItem::Emoji(_)
    )
}

fn should_debounce_preview(item: Option<&OmniItem>) -> bool {
    matches!(item, Some(OmniItem::Clipboard(_)))
}

fn activate_omni_item(
    item: &OmniItem,
    secondary_modifier: bool,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) {
    match item {
        OmniItem::App(app) => {
            let gpu_mode = if should_force_dgpu_launch(
                OmniMode::Apps,
                secondary_modifier,
                false,
                false,
            ) {
                GpuLaunchMode::Dgpu
            } else {
                GpuLaunchMode::Auto
            };
            let _ = tx.send(UiEvent::LaunchDesktopApp {
                app: app.clone(),
                gpu_mode,
            });
        }
        OmniItem::Clipboard(clip) => {
            let _ = tx.send(UiEvent::ActivateClipboardRow {
                row_id: clip.id,
                mime_type: clip.mime_type.clone(),
                auto_paste: !secondary_modifier,
            });
        }
        OmniItem::Window(win) => {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            });
            let _ = tx.send(UiEvent::FocusWindow(win.id));
        }
        OmniItem::Calc(res) => {
            let label = match locale {
                UiLocale::ZhCn => format!("已复制结果 {}", res.primary_output),
                UiLocale::EnUs => format!("Copied {}", res.primary_output),
            };
            let _ = tx.send(UiEvent::CopyTextAndClose {
                text: res.primary_output.clone(),
                label,
            });
        }
        OmniItem::OsAction(action, _) => {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            });
            let _ = tx.send(action.to_ui_event(locale, ctx.current_rail_style));
        }
        OmniItem::StudioSetting(setting) => {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            });
            let _ = tx.send(UiEvent::OpenStudioCard {
                tab: setting.tab,
                card_id: setting.card_id.to_string(),
            });
        }
        OmniItem::Emoji(entry) => {
            let glyph = entry.glyph.to_string();
            let label = match locale {
                UiLocale::ZhCn => format!("已复制 {glyph}"),
                UiLocale::EnUs => format!("Copied {glyph}"),
            };
            let _ = tx.send(UiEvent::CopyTextAndClose { text: glyph, label });
        }
        OmniItem::Snippet(snip) => {
            (ctx.on_snippet_copy)(snip.key.clone(), snip.text.clone());
        }
        OmniItem::SnippetCmd(cmd) => {
            (ctx.on_snippet_cmd)(cmd.clone());
        }
        OmniItem::File(file) => {
            if secondary_modifier {
                let path_str = file.path.to_string_lossy().into_owned();
                let label = match locale {
                    UiLocale::ZhCn => format!("已复制路径 {}", file.name),
                    UiLocale::EnUs => format!("Copied path {}", file.name),
                };
                let _ = tx.send(UiEvent::CopyTextAndClose {
                    text: path_str,
                    label,
                });
            } else {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                open_path_detached(file.path.clone());
            }
        }
        OmniItem::Process(proc) => {
            (ctx.on_process_signal)(proc.pid, proc.name.clone(), secondary_modifier);
        }
    }
}

fn collect_focusable_buttons(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Button> {
    fn walk(w: &gtk4::Widget, out: &mut Vec<gtk4::Button>) {
        if let Ok(btn) = w.clone().downcast::<gtk4::Button>()
            && btn.is_visible()
            && btn.is_sensitive()
            && btn.is_focusable()
        {
            out.push(btn);
            return;
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            walk(&c, out);
            child = c.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(root.as_ref(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use niridesk_design::validate_single_language_copy;
    use niridesk_ipc::StudioTab;
    use niridesk_sys::{StateStore, UserDesktopState, eval_omni_expression};
    use tokio::sync::mpsc;

    use super::list_rendering::{
        format_calc_subtitle_for_locale, format_color_swatch_readouts, swatch_foreground_is_light,
    };
    use super::query_engine::TEXTURE_CACHE_CAP;
    use super::*;
    use crate::state::PowerActionKind;

    #[test]
    fn texture_lru_cache_evicts_oldest_and_calc_mode_detects_equals_prefix() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            // 1. Verify LRU eviction keeps recently used entry #1 and evicts entry #2
            let mut lru = TextureLruCache::default();
            let bytes = glib::Bytes::from_static(&[255, 0, 0, 255]);
            for id in 1..=(TEXTURE_CACHE_CAP as i64) {
                let tex =
                    gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
                        .upcast::<gdk4::Texture>();
                lru.insert(id, tex);
            }
            assert!(lru.get(1).is_some());
            let tex9 = gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
                .upcast::<gdk4::Texture>();
            lru.insert(9, tex9);
            assert!(lru.get(2).is_none());
            assert!(lru.get(1).is_some());
            assert!(lru.get(9).is_some());

            // 2. Verify `=` prefix highlights Calc mode chip and updates primary icon
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.OmniUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let store = StateStore::open_in_memory().unwrap();
            let model = ShellModel::new(true, store, UserDesktopState::default());
            let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
            let omni = OmniRaySurface::new(&app, &model, ui_tx);

            omni.set_query("=2+2", &model);
            assert!(omni.mode_buttons[3].has_css_class("active"));
            assert!(!omni.mode_buttons[0].has_css_class("active"));
            assert_eq!(
                omni.search_entry.primary_icon_name().as_deref(),
                Some("accessories-calculator-symbolic")
            );

            // 3. Verify `>` command palette shows actions/settings and Enter fires OpenStudioCard / UiEvent
            omni.set_query(">net-vpn", &model);
            assert_eq!(
                omni.search_entry.primary_icon_name().as_deref(),
                Some("preferences-system-symbolic")
            );
            assert!(!omni.items.borrow().is_empty());
            let selected = omni.items.borrow()[0].clone();
            assert!(matches!(
                selected,
                OmniItem::StudioSetting(s) if s.card_id == "net-vpn"
            ));
            activate_omni_item(&selected, false, UiLocale::ZhCn, &omni.ui_tx, &omni.preview_ctx_base);
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::OpenStudioCard {
                    tab: StudioTab::NetworkRemote,
                    ref card_id
                }) if card_id == "net-vpn"
            ));

            omni.set_query(">lock", &model);
            let act_item = omni.items.borrow()[0].clone();
            activate_omni_item(&act_item, false, UiLocale::EnUs, &omni.ui_tx, &omni.preview_ctx_base);
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::ExecutePowerAction(PowerActionKind::Lock))
            ));

            // 3b. Verify mouse-click parity (`row.activate()` & preview footer button click &
            // single-click activation predicates + pointer cursors) matches Enter identically!
            omni.set_query(">net-vpn", &model);
            let setting_item = omni.items.borrow()[0].clone();
            assert!(should_activate_row_on_single_click(&setting_item));
            assert!(!should_debounce_preview(Some(&setting_item)));
            let row0 = omni.listbox.row_at_index(0).expect("row 0 exists");
            assert_eq!(
                row0.cursor().and_then(|c| c.name()).as_deref(),
                Some("pointer")
            );
            row0.emit_activate();
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::OpenStudioCard {
                    tab: StudioTab::NetworkRemote,
                    ref card_id
                }) if card_id == "net-vpn"
            ));
            omni.set_query(">lock", &model);
            let os_item = omni.items.borrow()[0].clone();
            assert!(should_activate_row_on_single_click(&os_item));
            assert!(!should_debounce_preview(Some(&os_item)));
            omni.listbox.row_at_index(0).unwrap().emit_activate();
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::ExecutePowerAction(PowerActionKind::Lock))
            ));

            // 4. Verify Ctrl+1..4 shortcuts map cleanly to all 4 OmniMode tabs
            assert_eq!(mode_for_ctrl_shortcut(false, gdk4::Key::_1), None);
            assert_eq!(mode_for_ctrl_shortcut(true, gdk4::Key::_1), Some(OmniMode::Apps));
            assert_eq!(
                mode_for_ctrl_shortcut(true, gdk4::Key::_2),
                Some(OmniMode::Clipboard)
            );
            assert_eq!(
                mode_for_ctrl_shortcut(true, gdk4::Key::_3),
                Some(OmniMode::Windows)
            );
            assert_eq!(mode_for_ctrl_shortcut(true, gdk4::Key::_4), Some(OmniMode::Calc));
            assert_eq!(mode_for_ctrl_shortcut(true, gdk4::Key::KP_3), Some(OmniMode::Windows));

            // 5. Verify Alt+Return forces dGPU launch in Apps mode cleanly
            assert!(!should_force_dgpu_launch(OmniMode::Apps, false, false, false));
            assert!(should_force_dgpu_launch(OmniMode::Apps, false, false, true));
            assert!(should_force_dgpu_launch(OmniMode::Apps, true, false, false));
            assert!(!should_force_dgpu_launch(OmniMode::Calc, false, false, true));
        });
    }

    #[test]
    fn color_swatch_readouts_and_calc_subtitle_format_cleanly_in_both_locales() {
        let eval_hex = eval_omni_expression("#39C5BB").expect("eval #39C5BB");
        let sw = eval_hex.color.as_ref().expect("color swatch");
        let en = format_color_swatch_readouts(sw, UiLocale::EnUs);
        assert_eq!(en.hex, "#39C5BB");
        assert_eq!(en.rgb_display, "RGB(57, 197, 187)");
        assert_eq!(en.rgb_copy, "rgb(57, 197, 187)");
        assert_eq!(en.hsl_tag, "HSL");
        assert!(en.hsl_copy.starts_with("hsl("));
        assert!(en.oklch_copy.starts_with("oklch("));
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en.rgb_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en.hsl_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en.oklch_display),
            Ok(())
        );

        let zh = format_color_swatch_readouts(sw, UiLocale::ZhCn);
        assert_eq!(zh.hsl_tag, "色相明度");
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh.hex), Ok(()));
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.rgb_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.hsl_tag),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.hsl_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.oklch_display),
            Ok(())
        );

        let eval_alpha = eval_omni_expression("rgba(57, 197, 187, 0.5)").expect("eval rgba");
        let alpha_ro = format_color_swatch_readouts(
            eval_alpha.color.as_ref().unwrap(),
            UiLocale::EnUs,
        );
        assert!(alpha_ro.rgb_copy.starts_with("rgba(57, 197, 187,"));
        assert!(alpha_ro.hsl_copy.starts_with("hsla("));
        assert!(alpha_ro.oklch_copy.contains('/'));

        let eval_hz = eval_omni_expression("160hz in ms").expect("eval 160hz in ms");
        assert_eq!(eval_hz.primary_output, "6.25 ms");
        let zh_hz = format_calc_subtitle_for_locale(&eval_hz, UiLocale::ZhCn);
        assert!(zh_hz.contains("6.25 ms"));
        assert_eq!(
            format_calc_subtitle_for_locale(&eval_hz, UiLocale::EnUs),
            eval_hz.subtitle
        );
        let eval_int = eval_omni_expression("3840/1.25").expect("eval 3840/1.25");
        let zh_int = format_calc_subtitle_for_locale(&eval_int, UiLocale::ZhCn);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh_int), Ok(()));
        let zh_hex_sub = format_calc_subtitle_for_locale(&eval_hex, UiLocale::ZhCn);
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh_hex_sub),
            Ok(())
        );

        assert!(!swatch_foreground_is_light(15, 23, 42, 32));
        assert!(swatch_foreground_is_light(15, 23, 42, 230));
        assert!(!swatch_foreground_is_light(57, 197, 187, 255));
    }

    #[test]
    fn bounded_app_icon_cache_enforces_cap_evicts_lru_and_prunes_stale_entries() {
        let mut cache = BoundedIconCache::new(APP_ICON_CACHE_CAP);
        for i in 0..APP_ICON_CACHE_CAP {
            cache.insert(format!("app-{i}"), i);
        }
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);

        cache.insert("app-0".to_string(), 999);
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);

        cache.insert("new-arch-app".to_string(), 42);
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);
        assert_eq!(cache.get("new-arch-app"), Some(&42));
        assert_eq!(cache.get("app-0"), Some(&999));
        assert_eq!(cache.get("app-1"), None);

        let half = APP_ICON_CACHE_CAP / 2;
        let active_refs: Vec<String> = (half..APP_ICON_CACHE_CAP)
            .map(|i| format!("app-{i}"))
            .chain(std::iter::once("new-arch-app".to_string()))
            .collect();
        let active_set: HashSet<&str> = active_refs.iter().map(String::as_str).collect();
        cache.retain_active(&active_set);
        assert_eq!(cache.len(), (APP_ICON_CACHE_CAP - half) + 1);
        assert!(cache.get("app-2").is_none());
        assert_eq!(cache.get(&format!("app-{half}")), Some(&half));
        assert_eq!(cache.get("new-arch-app"), Some(&42));
    }

    #[test]
    fn clipboard_2_filter_pills_and_preview_transforms_respect_single_language_and_url_safety() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for cat in ClipboardCategory::ALL {
                let lbl = clipboard_category_label(cat, loc);
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "category pill label {lbl:?} failed single-language purity for {loc:?}"
                );
            }
        }

        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.Clip2Unit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let store = StateStore::open_in_memory().unwrap();
            let id_json = store
                .record_clipboard("text/plain", br#"{"hello":"world"}"#, 100)
                .unwrap();
            let id_url = store
                .record_clipboard("text/plain", b"https://archlinux.org", 200)
                .unwrap();
            let id_js = store
                .record_clipboard("text/plain", b"javascript:alert(1)", 250)
                .unwrap();
            let id_img = store
                .record_clipboard("image/png", b"\x89PNG\r\n\x1a\nfake", 300)
                .unwrap();
            store.set_clipboard_pinned(id_json, true).unwrap();

            let model = ShellModel::new(true, store, UserDesktopState::default());
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let omni = OmniRaySurface::new(&app, &model, ui_tx);

            // Filter bar hidden in Apps mode, visible in Clipboard mode
            omni.set_mode_and_reset_query(OmniMode::Apps, true);
            omni.refresh_results(&model);
            assert!(!omni.clip_filter_bar.property::<bool>("visible"));

            omni.set_mode_and_reset_query(OmniMode::Clipboard, true);
            omni.refresh_results(&model);
            assert!(omni.clip_filter_bar.property::<bool>("visible"));

            // Pinned JSON row floats to index 0
            assert!(matches!(
                omni.items.borrow().first(),
                Some(OmniItem::Clipboard(c)) if c.id == id_json && c.pinned
            ));

            fn collect_button_labels(w: &gtk4::Widget, out: &mut Vec<String>) {
                if let Ok(btn) = w.clone().downcast::<gtk4::Button>()
                    && let Some(lbl) = btn.label()
                {
                    out.push(lbl.to_string());
                }
                let mut child = w.first_child();
                while let Some(c) = child {
                    collect_button_labels(&c, out);
                    child = c.next_sibling();
                }
            }

            // JSON clip shows Copy Plain + Format JSON, NOT Open Link
            let mut btns_json = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_json);
            assert!(btns_json.iter().any(|b| b == "复制纯文本"));
            assert!(btns_json.iter().any(|b| b == "格式化文本"));
            assert!(!btns_json.iter().any(|b| b == "打开链接"));

            // Click Links pill -> only id_url shown (javascript: excluded!)
            omni.clip_filter_buttons[3].emit_clicked();
            assert_eq!(omni.items.borrow().len(), 1);
            assert!(matches!(
                omni.items.borrow()[0],
                OmniItem::Clipboard(ref c) if c.id == id_url
            ));
            let mut btns_link = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_link);
            assert!(btns_link.iter().any(|b| b == "打开链接"));
            assert!(!btns_link.iter().any(|b| b == "格式化文本"));

            // Click Text pill -> javascript: clip is in Text and MUST NOT show Open Link
            omni.clip_filter_buttons[2].emit_clicked();
            let js_idx = omni
                .items
                .borrow()
                .iter()
                .position(|it| matches!(it, OmniItem::Clipboard(c) if c.id == id_js))
                .expect("javascript: entry stays in Text");
            let js_item = omni.items.borrow()[js_idx].clone();
            render_preview_pane(
                &omni.preview_box,
                Some(&js_item),
                None,
                None,
                OmniMode::Clipboard,
                true,
                UiLocale::ZhCn,
                &omni.tex_cache,
                &omni.app_icon_cache.borrow(),
                &omni.ui_tx,
                &omni.preview_ctx_base,
            );
            let mut btns_js = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_js);
            assert!(btns_js.iter().any(|b| b == "复制纯文本"));
            assert!(!btns_js.iter().any(|b| b == "打开链接"));

            // Click Images pill -> only id_img shown with Extract Text button
            omni.clip_filter_buttons[4].emit_clicked();
            assert_eq!(omni.items.borrow().len(), 1);
            assert!(matches!(
                omni.items.borrow()[0],
                OmniItem::Clipboard(ref c) if c.id == id_img
            ));
            let mut btns_img = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_img);
            assert!(btns_img.iter().any(|b| b == "提取文字"));
        });
    }

    #[test]
    fn clipboard_ctrl_p_handles_pin_sorting_and_clear_unpinned_preserves_pinned_rows() {
        let store = StateStore::open_in_memory().unwrap();
        let id_old = store
            .record_clipboard("text/plain", b"keep-me", 100)
            .unwrap();
        let _id_new = store
            .record_clipboard("text/plain", b"drop-me", 500)
            .unwrap();
        assert!(store.set_clipboard_pinned(id_old, true).unwrap());
        let rows = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(rows[0].id, id_old);
        assert!(rows[0].pinned);
        assert_eq!(store.clear_unpinned_clipboard().unwrap(), 1);
        let remaining = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, id_old);
    }
}
