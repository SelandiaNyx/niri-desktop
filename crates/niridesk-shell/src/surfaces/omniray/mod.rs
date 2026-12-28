//! Surface 3: `Omni-Ray` (`Mod+Space` / `Mod+V`, `namespace = "niridesk-omniray"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `760 × 480` upper-third floating command palette, Studio deep-jump launcher & clipboard deck:
//! - [`commands_catalog`]: Instant OS Actions (with live state badges) + Deep Studio Settings Entries (`zh_CN` & `en_US`)
//! - [`power_modes`]: Bounded async `$HOME` file quick-jump (`.`), UID-filtered `/proc` process manager (`!`), and fuzzy/acronym window scorer
//! - [`query_engine`]: `>` / `:` / `;` / `.` / `!` prefix routing + unified `.desktop` / command / calc / window / clipboard ranking & bounded caches
//! - [`list_rendering`]: Left `296px` row list + Right `440px` Live Rich Preview Pane + OKLCH color swatches
//! - [`ui_chrome`]: Window, mode switcher bar, search entry, Clipboard 2.0 filter pills, and split body chrome
//! - [`callbacks`]: Snippet expansion/CRUD, inline image OCR, armed process signaling, and debounced preview wiring
//! - [`controllers`]: Focus-loss dismissal, entry activate, pointer clicks, mode clicks, and capture-phase keyboard navigation
//! - This `mod.rs`: `OmniRaySurface` struct, thin `new()` orchestrator, and focus/animation/disarm lifecycle methods.

mod callbacks;
mod clipboard_ops;
mod commands_catalog;
mod controllers;
mod input_handlers;
mod list_rendering;
mod power_modes;
mod preview_and_state;
mod query_engine;
mod sanitize;
#[cfg(test)]
mod tests;
mod ui_chrome;

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::ClipboardSummary;
use niridesk_sys::apps_and_store::SnippetEntry;
use niridesk_sys::db::ClipboardCategory;
use tokio::sync::mpsc::UnboundedSender;

pub use commands_catalog::audit_command_catalog_copy;
use list_rendering::OmniPreviewCtx;
use power_modes::{FileSearchResult, UserProcessEntry};
use query_engine::{
    APP_ICON_CACHE_CAP, BoundedIconCache, OmniItem, PowerPrefix, TextureLruCache,
};

use crate::state::{OmniMode, ShellModel, UiEvent};
use crate::surfaces::{
    animate_revealer_close, animate_revealer_open, compute_rail_exclusive_zone_px,
    resolve_monitor_height_px, trigger_reliable_focus_grab,
};

/// Compute upper-third top margin for `Omni-Ray` proportionally to active monitor height so
/// `760×480` stays centered comfortably on `720p` laptops as well as `1440p`/`4K` displays.
pub(crate) fn compute_omniray_top_margin(monitor_height_px: i32) -> i32 {
    ((f64::from(monitor_height_px.max(600))) * 0.14)
        .round()
        .clamp(72.0, 180.0) as i32
}

/// Compute Layer-Shell top margin for `Omni-Ray` (`exclusive_zone = -1`), adding docked Top-rail
/// clearance when visible while keeping horizontal centering unaffected by Left/Right rails.
pub(crate) fn compute_omniray_top_margin_for_edge(
    monitor_height_px: i32,
    rail_edge: DockEdge,
    rail_visible: bool,
    rail_exclusive_zone_px: i32,
) -> i32 {
    let base = compute_omniray_top_margin(monitor_height_px);
    if rail_edge == DockEdge::Top && rail_visible {
        base.saturating_add(rail_exclusive_zone_px.clamp(0, 256))
    } else {
        base
    }
}

/// A second activation confirms one exact process and one action. The timestamp
/// is checked independently of the GTK timer in case the main loop was busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SignalPrompt {
    target: niridesk_sys::ProcessTarget,
    force: bool,
    armed_at: std::time::Instant,
}

impl SignalPrompt {
    const TTL: std::time::Duration = std::time::Duration::from_secs(3);

    fn matches(self, target: niridesk_sys::ProcessTarget, force: bool) -> bool {
        self.target == target && self.force == force && self.armed_at.elapsed() < Self::TTL
    }
}

type OmniRenderKey = (
    OmniMode,
    ClipboardCategory,
    String,
    u64,
    UiLocale,
    u64,
    Option<SignalPrompt>,
    Option<i64>,
);
type UiChromeKey = (OmniMode, PowerPrefix, ClipboardCategory, UiLocale, i32);
type ClipSummariesCache = Rc<RefCell<Option<(u64, Vec<ClipboardSummary>)>>>;
type SelectedImageBytes = Rc<RefCell<Option<(i64, Vec<u8>)>>>;
type ProcessSignalCallback = Rc<dyn Fn(niridesk_sys::ProcessTarget, String, bool)>;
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
    rail_edge: Cell<DockEdge>,
    rail_visible: Cell<bool>,
    rail_exclusive_zone_px: Cell<i32>,
    current_rail_style: Rc<Cell<RailStyle>>,
    snippets_cache: Rc<RefCell<Option<Vec<SnippetEntry>>>>,
    latest_clipboard_text: Rc<RefCell<Option<String>>>,
    file_search_gen: Arc<AtomicU64>,
    file_results: Rc<RefCell<Vec<FileSearchResult>>>,
    last_file_query: Rc<RefCell<Option<String>>>,
    proc_refresh_gen: Arc<AtomicU64>,
    proc_results: Rc<RefCell<Vec<UserProcessEntry>>>,
    proc_snapshot_at: Rc<Cell<Option<Instant>>>,
    pending_signal: Rc<Cell<Option<SignalPrompt>>>,
    signal_timer: Rc<RefCell<Option<glib::SourceId>>>,
    preview_ctx_base: OmniPreviewCtx,
    _self_ocr_slot: Rc<RefCell<Option<ImageOcrCallback>>>,
    _self_proc_sig_slot: Rc<RefCell<Option<ProcessSignalCallback>>>,
    tex_cache: Rc<RefCell<TextureLruCache>>,
    app_icon_cache: Rc<RefCell<BoundedIconCache<gdk4::Texture>>>,
    failed_app_icons: Rc<RefCell<HashSet<String>>>,
    known_app_icons: Rc<RefCell<HashSet<String>>>,
    lazy_icon_queue: Rc<RefCell<VecDeque<String>>>,
    lazy_icon_queued: Rc<RefCell<HashSet<String>>>,
    lazy_icon_gen: Rc<Cell<u64>>,
    lazy_icon_active_gen: Rc<Cell<u64>>,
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
        let locale = Rc::new(Cell::new(model.locale()));
        let mode = Rc::new(Cell::new(OmniMode::Apps));
        let clip_category = Rc::new(Cell::new(ClipboardCategory::All));
        let clip_summaries_cache: ClipSummariesCache = Rc::new(RefCell::new(None));
        let selected_image_bytes: SelectedImageBytes = Rc::new(RefCell::new(None));
        let ocr_busy_clip_id: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(None));
        let ocr_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let last_render_key: Rc<RefCell<Option<OmniRenderKey>>> = Rc::new(RefCell::new(None));
        let current_rail_style = Rc::new(Cell::new(model.snapshot.rail_style));
        let snippets_cache: Rc<RefCell<Option<Vec<SnippetEntry>>>> = Rc::new(RefCell::new(None));
        let latest_clipboard_text: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let file_search_gen = Arc::new(AtomicU64::new(0));
        let file_results: Rc<RefCell<Vec<FileSearchResult>>> = Rc::new(RefCell::new(Vec::new()));
        let last_file_query: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let proc_refresh_gen = Arc::new(AtomicU64::new(0));
        let proc_results: Rc<RefCell<Vec<UserProcessEntry>>> = Rc::new(RefCell::new(Vec::new()));
        let proc_snapshot_at: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let pending_signal: Rc<Cell<Option<SignalPrompt>>> = Rc::new(Cell::new(None));
        let signal_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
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

        let chrome = ui_chrome::build_omniray_chrome(app, model, &locale, &ui_tx);
        let cbs = callbacks::build_omniray_callbacks(callbacks::OmniCallbackWiring {
            ephemeral_mode: model.ephemeral,
            mode: &mode,
            clip_category: &clip_category,
            clip_filter_buttons: &chrome.clip_filter_buttons,
            clip_summaries_cache: &clip_summaries_cache,
            selected_image_bytes: &selected_image_bytes,
            ocr_busy_clip_id: &ocr_busy_clip_id,
            ocr_gen: &ocr_gen,
            search_entry: &chrome.search_entry,
            listbox: &chrome.listbox,
            preview_box: &chrome.preview_box,
            items: &items,
            locale: &locale,
            current_rail_style: &current_rail_style,
            snippets_cache: &snippets_cache,
            latest_clipboard_text: &latest_clipboard_text,
            pending_signal: &pending_signal,
            signal_timer: &signal_timer,
            tex_cache: &tex_cache,
            app_icon_cache: &app_icon_cache,
            preview_debounce_timer: &preview_debounce_timer,
            last_render_key: &last_render_key,
            ui_tx: &ui_tx,
        });
        controllers::wire_omniray_controllers(
            &chrome.window,
            &chrome.search_entry,
            &chrome.list_scroller,
            &chrome.listbox,
            &chrome.preview_box,
            &chrome.mode_buttons,
            &mode,
            &items,
            &locale,
            &current_rail_style,
            &pending_signal,
            &file_search_gen,
            &pending_focus,
            &had_active_focus,
            &cbs.preview_ctx_base,
            &ui_tx,
        );

        Self {
            window: chrome.window,
            revealer: chrome.revealer,
            anim_gen: Rc::new(Cell::new(0)),
            card: chrome.card,
            split_row: chrome.split_row,
            mode,
            mode_buttons: chrome.mode_buttons,
            clip_category,
            clip_filter_bar: chrome.clip_filter_bar,
            clip_filter_buttons: chrome.clip_filter_buttons,
            clip_summaries_cache,
            selected_image_bytes,
            ocr_busy_clip_id,
            ocr_gen,
            clear_clip_btn: chrome.clear_clip_btn,
            clear_clip_armed: chrome.clear_clip_armed,
            clear_clip_timer: chrome.clear_clip_timer,
            hint_label: chrome.hint_label,
            close_btn: chrome.close_btn,
            search_entry: chrome.search_entry,
            list_scroller: chrome.list_scroller,
            listbox: chrome.listbox,
            preview_box: chrome.preview_box,
            items,
            locale,
            rail_edge: Cell::new(model.snapshot.rail_edge),
            rail_visible: Cell::new(model.snapshot.rail_visible),
            rail_exclusive_zone_px: Cell::new(compute_rail_exclusive_zone_px(
                model.snapshot.rail_visible,
                model.snapshot.rail_style,
                model.theme.corner_profile,
                i32::from(model.theme.geometry.rail_width_px),
                i32::from(model.theme.geometry.island_margin_px),
            )),
            current_rail_style,
            snippets_cache,
            latest_clipboard_text,
            file_search_gen,
            file_results,
            last_file_query,
            proc_refresh_gen,
            proc_results,
            proc_snapshot_at,
            pending_signal,
            signal_timer,
            preview_ctx_base: cbs.preview_ctx_base,
            _self_ocr_slot: cbs.self_ocr_slot,
            _self_proc_sig_slot: cbs.self_proc_sig_slot,
            tex_cache,
            app_icon_cache,
            failed_app_icons: Rc::new(RefCell::new(HashSet::new())),
            known_app_icons,
            lazy_icon_queue: Rc::new(RefCell::new(VecDeque::new())),
            lazy_icon_queued: Rc::new(RefCell::new(HashSet::new())),
            lazy_icon_gen: Rc::new(Cell::new(1)),
            lazy_icon_active_gen: Rc::new(Cell::new(0)),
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

    /// Re-synchronize `Omni-Ray`'s top margin to the active monitor height and rail clearance.
    pub fn sync_monitor_placement(&self) {
        if gtk4_layer_shell::is_supported() {
            self.window.set_margin(
                Edge::Top,
                compute_omniray_top_margin_for_edge(
                    resolve_monitor_height_px(),
                    self.rail_edge.get(),
                    self.rail_visible.get(),
                    self.rail_exclusive_zone_px.get(),
                ),
            );
        }
    }

    /// Update docked-rail clearance metadata so `exclusive_zone = -1` clears a visible Top rail.
    pub fn sync_rail_clearance(
        &self,
        rail_edge: DockEdge,
        rail_visible: bool,
        rail_exclusive_zone_px: i32,
    ) {
        self.rail_edge.set(rail_edge);
        self.rail_visible.set(rail_visible);
        self.rail_exclusive_zone_px.set(rail_exclusive_zone_px);
        self.sync_monitor_placement();
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        self.sync_monitor_placement();
        animate_revealer_open(&self.revealer, 120, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        self.disarm_clear_clip();
        self.disarm_sigkill();
        if let Some(src) = self.preview_debounce_timer.borrow_mut().take() {
            src.remove();
        }
        let next_icon_gen = self.lazy_icon_gen.get().wrapping_add(1).max(1);
        self.lazy_icon_gen.set(next_icon_gen);
        self.lazy_icon_active_gen.set(0);
        self.lazy_icon_queue.borrow_mut().clear();
        self.lazy_icon_queued.borrow_mut().clear();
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
        if let Some(src) = self.signal_timer.borrow_mut().take() {
            src.remove();
        }
        self.pending_signal.set(None);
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

impl Drop for OmniRaySurface {
    fn drop(&mut self) {
        let next = self.lazy_icon_gen.get().wrapping_add(1).max(1);
        self.lazy_icon_gen.set(next);
        self.lazy_icon_active_gen.set(0);
        self.lazy_icon_queue.borrow_mut().clear();
        self.lazy_icon_queued.borrow_mut().clear();
        if let Some(src) = self.preview_debounce_timer.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.clear_clip_timer.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.signal_timer.borrow_mut().take() {
            src.remove();
        }
    }
}

use input_handlers::icon_for_mode;
#[cfg(test)]
pub(crate) use input_handlers::{mode_for_ctrl_shortcut, should_force_dgpu_launch};
