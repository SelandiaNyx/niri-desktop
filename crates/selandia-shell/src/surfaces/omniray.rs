//! Surface 3: `Omni-Ray` (`Mod+Space` / `Mod+V`, `namespace = "selandia-omniray"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `760 × 480` upper-third floating command & clipboard deck:
//! - Pure single-language Mode Switcher (`应用` | `剪贴板` | `窗口` | `速算` vs `Apps` | `Clipboard` | `Windows` | `Calculator`)
//! - Guaranteed focus grab on `search_entry` (`Up`/`Down`, `Ctrl+J`/`Ctrl+K`, `Tab`, `Enter`, `Shift+Enter`, `Delete`, `Ctrl+P`, `Esc`)
//! - Left `320px` keyboard-navigable result list + auto-scroll
//! - Right `440px` Live Rich Preview Pane + `VirtualKeyboard` auto-paste.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::{tr, validate_single_language_copy};
use selandia_ipc::{ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::{
    ClipboardSummary, ColorSwatchInfo, DesktopAppEntry, GpuLaunchMode, NiriWindow, OmniEvalResult,
    StateStore, eval_omni_expression, rank_desktop_apps,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{OmniMode, ShellModel, UiEvent, format_bytes_human, now_epoch_ms};
use crate::surfaces::{
    animate_revealer_close, animate_revealer_open, clear_box_children, clear_listbox_rows,
    init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab,
};

const MAX_DISPLAY_RESULTS: usize = 48;
const MAX_CODE_PREVIEW_CHARS: usize = 3072;
const TEXTURE_CACHE_CAP: usize = 4;
const APP_ICON_CACHE_SIZE: i32 = 48;
const APP_ICON_CACHE_CAP: usize = 256;

#[derive(Default)]
struct TextureLruCache {
    entries: Vec<(i64, gdk4::Texture)>,
}

impl TextureLruCache {
    fn get(&mut self, id: i64) -> Option<gdk4::Texture> {
        let pos = self.entries.iter().position(|(k, _)| *k == id)?;
        let item = self.entries.remove(pos);
        let tex = item.1.clone();
        self.entries.push(item);
        Some(tex)
    }

    fn insert(&mut self, id: i64, tex: gdk4::Texture) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == id) {
            self.entries.remove(pos);
        } else if self.entries.len() >= TEXTURE_CACHE_CAP {
            self.entries.remove(0);
        }
        self.entries.push((id, tex));
    }
}

#[derive(Debug)]
pub(crate) struct BoundedIconCache<T> {
    cap: usize,
    entries: HashMap<String, T>,
    order: VecDeque<String>,
}

impl<T> BoundedIconCache<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: HashMap::with_capacity(cap.min(256)),
            order: VecDeque::with_capacity(cap.min(256)),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.entries.get(key)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn insert(&mut self, key: String, val: T) {
        if self.cap == 0 {
            return;
        }
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), val);
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key);
            return;
        }
        while self.entries.len() >= self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else if let Some(any_key) = self.entries.keys().next().cloned() {
                self.entries.remove(&any_key);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, val);
    }

    pub(crate) fn retain_active(&mut self, active: &HashSet<&str>) {
        self.entries.retain(|k, _| active.contains(k.as_str()));
        self.order.retain(|k| active.contains(k.as_str()));
    }
}

#[derive(Debug, Clone)]
enum OmniItem {
    App(Box<DesktopAppEntry>),
    Clipboard(ClipboardSummary),
    Window(NiriWindow),
    Calc(OmniEvalResult),
}

pub struct OmniRaySurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    card: gtk4::Box,
    split_row: gtk4::Box,
    mode: Rc<Cell<OmniMode>>,
    mode_buttons: [gtk4::Button; 4],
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
    tex_cache: Rc<RefCell<TextureLruCache>>,
    app_icon_cache: Rc<RefCell<BoundedIconCache<gdk4::Texture>>>,
    known_app_icons: Rc<RefCell<HashSet<String>>>,
    preview_debounce_timer: Rc<RefCell<Option<glib::SourceId>>>,
    last_render_key: RefCell<Option<(OmniMode, String, u64, UiLocale)>>,
    last_ui_chrome_key: RefCell<Option<(OmniMode, UiLocale, i32, i32)>>,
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
        window.set_title(Some("Selandia Omni-Ray"));
        init_layer_window(
            &window,
            "selandia-omniray",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
            window.set_anchor(Edge::Top, true);
            window.set_margin(Edge::Top, 176);
        }

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let revealer = gtk4::Revealer::new();
        revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 120 });
        revealer.set_reveal_child(true);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
        card.add_css_class("nyx-omniray");
        card.set_size_request(760, 480);
        card.set_margin_top(0);
        card.set_margin_bottom(0);
        card.set_margin_start(0);
        card.set_margin_end(0);

        let mode = Rc::new(Cell::new(OmniMode::Apps));
        let locale = Rc::new(Cell::new(loc));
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
            btn.add_css_class("nyx-chip");
            btn.set_focus_on_click(false);
            btn.set_cursor_from_name(Some("pointer"));
            top_bar.append(&btn);
            btn
        });

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        top_bar.append(&spacer);

        let clear_clip_armed = Rc::new(Cell::new(false));
        let clear_clip_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let clear_clip_btn = gtk4::Button::with_label(tr(loc, "清理未置顶", "Clear Unpinned"));
        clear_clip_btn.add_css_class("nyx-action-btn");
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
        close_btn.add_css_class("nyx-icon-btn");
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
        search_entry.add_css_class("nyx-omniray-entry");
        search_entry.set_primary_icon_name(Some(icon_for_mode(OmniMode::Apps)));
        search_entry.set_placeholder_text(Some(tr(
            loc,
            "搜索应用、剪贴板历史、窗口，或输入算式如 3840/1.25、#39C5BB…",
            "Search apps, clipboard, windows, or evaluate 3840/1.25, #39C5BB, 72F in C…",
        )));
        card.append(&search_entry);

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
        preview_box.add_css_class("nyx-preview-pane");
        preview_box.set_size_request(412, -1);
        preview_box.set_hexpand(true);
        preview_box.set_vexpand(true);

        split_row.append(&list_scroller);
        split_row.append(&preview_box);
        card.append(&split_row);

        let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let hint_label = gtk4::Label::new(Some(tr(
            loc,
            "Ctrl+1~4 切换模式 · Tab 轮换 · Enter 执行 · Shift+Enter 独显或仅复制 · Esc 关闭",
            "Ctrl+1–4 Mode · Tab Cycle · Enter Run · Shift+Enter dGPU/Copy · Esc Close",
        )));
        hint_label.add_css_class("nyx-caption");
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

        // Wire row selection -> 40ms debounced Live Rich Preview Pane (smooth key-repeat over images!)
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
            let tx = ui_tx.clone();
            listbox.connect_row_selected(move |_, _| {
                if let Some(prev_src) = timer_slot.borrow_mut().take() {
                    prev_src.remove();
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
                let tx_c = tx.clone();
                let src = glib::timeout_add_local_once(Duration::from_millis(40), move || {
                    *timer_c.borrow_mut() = None;
                    let idx = lb
                        .selected_row()
                        .and_then(|r| usize::try_from(r.index()).ok());
                    let borrowed = items_c.borrow();
                    let selected = idx.and_then(|i| borrowed.get(i));
                    let q_empty = entry_c.text().trim().is_empty();
                    let eff_mode = if entry_c.text().trim().starts_with('=') {
                        OmniMode::Calc
                    } else {
                        mode_c.get()
                    };
                    render_preview_pane(
                        &prev_c,
                        selected,
                        None,
                        None,
                        eff_mode,
                        q_empty,
                        loc_c.get(),
                        &cache_c,
                        &icons_c.borrow(),
                        &tx_c,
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
            let tx = ui_tx.clone();
            search_entry.connect_activate(move |_| {
                if let Some(row) = listbox_ref.selected_row()
                    && let Ok(idx) = usize::try_from(row.index())
                    && let Some(item) = items_ref.borrow().get(idx)
                {
                    activate_omni_item(item, false, loc_ref.get(), &tx);
                }
            });
        }

        // Double-click row activates primary action
        {
            let items_ref = Rc::clone(&items);
            let loc_ref = Rc::clone(&locale);
            let tx = ui_tx.clone();
            listbox.connect_row_activated(move |_, row| {
                if let Ok(idx) = usize::try_from(row.index())
                    && let Some(item) = items_ref.borrow().get(idx)
                {
                    activate_omni_item(item, false, loc_ref.get(), &tx);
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
            let items_ref = Rc::clone(&items);
            let mode_ref = Rc::clone(&mode);
            let loc_ref = Rc::clone(&locale);
            let tx = ui_tx.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _keycode, state| {
                let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
                let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);
                let alt = state.contains(gdk4::ModifierType::ALT_MASK);

                if keyval == gdk4::Key::Escape {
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
                    let _ = tx.send(UiEvent::OpenOmni(target_mode));
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Tab || keyval == gdk4::Key::ISO_Left_Tab {
                    let next_m = if shift || keyval == gdk4::Key::ISO_Left_Tab {
                        mode_ref.get().prev()
                    } else {
                        mode_ref.get().next()
                    };
                    let _ = tx.send(UiEvent::OpenOmni(next_m));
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
                    || (ctrl && (keyval == gdk4::Key::k || keyval == gdk4::Key::p))
                {
                    if ctrl && keyval == gdk4::Key::p && mode_ref.get() == OmniMode::Clipboard {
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
                        activate_omni_item(&item, false, loc_ref.get(), &tx);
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
                        activate_omni_item(item, force_secondary, loc_ref.get(), &tx);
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
            tex_cache,
            app_icon_cache,
            known_app_icons,
            preview_debounce_timer,
            last_render_key: RefCell::new(None),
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

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.revealer, 120, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        self.disarm_clear_clip();
        animate_revealer_close(&self.revealer, 120, reduced_motion, &self.anim_gen);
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
        let Some(renderer) = self.window.renderer() else {
            return;
        };
        let theme = gtk4::IconTheme::for_display(&display);
        let mut cache = self.app_icon_cache.borrow_mut();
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
            {
                continue;
            }
            if let Some(tex) = rasterize_app_icon_texture(&theme, &renderer, icon_name) {
                cache.insert(icon_name.to_string(), tex);
            }
        }
    }

    /// Synchronize cached desktop app icons when `DesktopAppsUpdated` arrives dynamically
    /// (e.g. after `pacman -S` / Flatpak install/removal), pruning uninstalled icons and
    /// prewarming newly added apps while remaining strictly bounded at `APP_ICON_CACHE_CAP`.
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

        let newly_added: Vec<String> = {
            let mut known = self.known_app_icons.borrow_mut();
            let added: Vec<String> = active_ordered
                .iter()
                .filter(|k| !known.contains(**k))
                .map(|k| (*k).to_string())
                .collect();
            known.clear();
            for k in &active_ordered {
                known.insert((*k).to_string());
            }
            added
        };

        {
            let mut cache = self.app_icon_cache.borrow_mut();
            cache.retain_active(&active_set);
            if let Some(display) = gdk4::Display::default()
                && let Some(renderer) = self.window.renderer()
            {
                let theme = gtk4::IconTheme::for_display(&display);
                for icon_name in newly_added.iter().take(APP_ICON_CACHE_CAP) {
                    if !cache.contains_key(icon_name)
                        && let Some(tex) = rasterize_app_icon_texture(&theme, &renderer, icon_name)
                    {
                        cache.insert(icon_name.clone(), tex);
                    }
                }
                for icon_name in active_ordered {
                    if cache.len() >= APP_ICON_CACHE_CAP {
                        break;
                    }
                    if !cache.contains_key(icon_name)
                        && let Some(tex) = rasterize_app_icon_texture(&theme, &renderer, icon_name)
                    {
                        cache.insert(icon_name.to_string(), tex);
                    }
                }
            }
        }
        self.invalidate_render_cache();
    }

    pub(crate) fn invalidate_render_cache(&self) {
        *self.last_render_key.borrow_mut() = None;
    }

    pub fn clear_transient_caches(&self) {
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
            .set_primary_icon_name(Some(icon_for_mode(new_mode)));
        for (i, m) in OmniMode::ALL.into_iter().enumerate() {
            if m == new_mode {
                self.mode_buttons[i].add_css_class("active");
            } else {
                self.mode_buttons[i].remove_css_class("active");
            }
        }
        self.clear_clip_btn
            .set_visible(new_mode == OmniMode::Clipboard);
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

    /// Refresh results & preview pane from `ShellModel` according to current `mode`, `locale`, and `search_entry` text.
    pub fn refresh_results(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let query = self.search_entry.text();
        let q_str = query.as_str().trim();
        let active_mode = if q_str.starts_with('=') {
            OmniMode::Calc
        } else {
            self.mode.get()
        };

        let chrome_key = (active_mode, loc, gap, 0);
        if *self.last_ui_chrome_key.borrow() != Some(chrome_key) {
            *self.last_ui_chrome_key.borrow_mut() = Some(chrome_key);
            self.card.set_spacing(gap);
            self.card.set_margin_top(0);
            self.card.set_margin_bottom(0);
            self.card.set_margin_start(0);
            self.card.set_margin_end(0);
            self.split_row.set_spacing(gap);

            self.window.set_title(Some("Selandia Omni-Ray"));
            self.search_entry
                .set_primary_icon_name(Some(icon_for_mode(active_mode)));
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
            self.hint_label.set_text(tr(
                loc,
                "Ctrl+1~4 切换模式 · Tab 轮换 · Enter 执行 · Shift+Enter 独显或仅复制 · Esc 关闭",
                "Ctrl+1–4 Mode · Tab Cycle · Enter Run · Shift+Enter dGPU/Copy · Esc Close",
            ));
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
            self.search_entry.set_placeholder_text(Some(tr(
                loc,
                "搜索应用、剪贴板历史、窗口，或输入算式如 3840/1.25、#39C5BB…",
                "Search apps, clipboard, windows, or evaluate 3840/1.25, #39C5BB, 72F in C…",
            )));
        }

        let next_key = (active_mode, q_str.to_string(), model.omni_data_gen, loc);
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
            .is_some_and(|(m, q, _, _)| *m == active_mode && q == q_str);
        let prev_idx = self
            .listbox
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok());
        let prev_scroll = self.list_scroller.vadjustment().value();
        *self.last_render_key.borrow_mut() = Some(next_key);

        let mut next_items: Vec<OmniItem> = Vec::with_capacity(MAX_DISPLAY_RESULTS);

        if active_mode != OmniMode::Clipboard
            && !q_str.is_empty()
            && let Some(eval) = eval_omni_expression(q_str)
        {
            next_items.push(OmniItem::Calc(eval));
        }

        match active_mode {
            OmniMode::Apps => {
                let frec = model.store.app_frecencies().unwrap_or_default();
                let now = now_epoch_ms();
                let ranked = rank_desktop_apps(
                    &model.desktop_apps,
                    q_str,
                    &frec,
                    now,
                    MAX_DISPLAY_RESULTS,
                );
                for scored in ranked {
                    next_items.push(OmniItem::App(Box::new(scored.app)));
                }
            }
            OmniMode::Clipboard => {
                if let Ok(rows) = model
                    .store
                    .search_clipboard_summaries(q_str, MAX_DISPLAY_RESULTS)
                {
                    for r in rows {
                        next_items.push(OmniItem::Clipboard(r));
                    }
                }
            }
            OmniMode::Windows => {
                let q_low = q_str.to_lowercase();
                let mut wins: Vec<NiriWindow> = model
                    .niri
                    .windows
                    .values()
                    .filter(|w| {
                        if q_low.is_empty() {
                            return true;
                        }
                        let t = w.title.as_deref().unwrap_or("").to_lowercase();
                        let a = w.app_id.as_deref().unwrap_or("").to_lowercase();
                        t.contains(&q_low) || a.contains(&q_low)
                    })
                    .cloned()
                    .collect();
                wins.sort_by(|a, b| {
                    b.is_focused
                        .cmp(&a.is_focused)
                        .then_with(|| a.workspace_id.cmp(&b.workspace_id))
                        .then_with(|| a.id.cmp(&b.id))
                });
                for w in wins.into_iter().take(MAX_DISPLAY_RESULTS) {
                    next_items.push(OmniItem::Window(w));
                }
            }
            OmniMode::Calc => {}
        }

        clear_listbox_rows(&self.listbox);
        let locale_code = loc.as_code();
        let now_ms = now_epoch_ms();
        let app_icons = self.app_icon_cache.borrow();

        for item in &next_items {
            let row = gtk4::ListBoxRow::new();
            row.add_css_class("nyx-omniray-row");
            let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

            let (icon_name, primary, badge) = match item {
                OmniItem::App(app) => (
                    app.icon
                        .as_deref()
                        .unwrap_or("application-x-executable-symbolic"),
                    app.localized_name(locale_code).to_string(),
                    if app.prefers_dgpu {
                        tr(loc, "独显", "dGPU").to_string()
                    } else {
                        String::new()
                    },
                ),
                OmniItem::Clipboard(clip) => {
                    let label = if clip.mime_type.starts_with("image/") {
                        match (clip.dimensions(), loc) {
                            (Some((w, h)), UiLocale::ZhCn) => {
                                format!("图像 {w}×{h} ({})", format_bytes_human(clip.payload_len))
                            }
                            (Some((w, h)), UiLocale::EnUs) => {
                                format!("Image {w}×{h} ({})", format_bytes_human(clip.payload_len))
                            }
                            (None, UiLocale::ZhCn) => {
                                format!("图像数据 ({})", format_bytes_human(clip.payload_len))
                            }
                            (None, UiLocale::EnUs) => {
                                format!("Image Data ({})", format_bytes_human(clip.payload_len))
                            }
                        }
                    } else {
                        let raw_prev = clip.text_preview.as_deref().unwrap_or("");
                        let one_line: String = raw_prev
                            .chars()
                            .map(|c| {
                                if c == '\n' || c == '\r' || c == '\0' {
                                    ' '
                                } else {
                                    c
                                }
                            })
                            .take(44)
                            .collect();
                        if one_line.trim().is_empty() {
                            match loc {
                                UiLocale::ZhCn => {
                                    format!("二进制数据 ({})", format_bytes_human(clip.payload_len))
                                }
                                UiLocale::EnUs => {
                                    format!("Binary Data ({})", format_bytes_human(clip.payload_len))
                                }
                            }
                        } else {
                            one_line
                        }
                    };
                    let icon = if clip.mime_type.starts_with("image/") {
                        "image-x-generic-symbolic"
                    } else {
                        "edit-paste-symbolic"
                    };
                    let clip_tag = if clip.pinned {
                        tr(loc, "置顶", "Pinned").to_string()
                    } else {
                        format_relative_time(clip.updated_at_ms, now_ms, loc)
                    };
                    (icon, label, clip_tag)
                }
                OmniItem::Window(win) => {
                    let title = win
                        .title
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .or(win.app_id.as_deref())
                        .unwrap_or(tr(loc, "未命名窗口", "Wayland Window"));
                    let ws_tag = win
                        .workspace_id
                        .map(|id| match loc {
                            UiLocale::ZhCn => format!("工作区 {id}"),
                            UiLocale::EnUs => format!("WS #{id}"),
                        })
                        .unwrap_or_else(|| tr(loc, "浮动", "Float").into());
                    let resolved_icon = win
                        .app_id
                        .as_deref()
                        .and_then(|aid| resolve_window_icon(aid, &model.desktop_apps))
                        .unwrap_or("preferences-system-windows-symbolic");
                    (resolved_icon, title.to_string(), ws_tag)
                }
                OmniItem::Calc(res) => (
                    "accessories-calculator-symbolic",
                    format!("= {}", res.primary_output),
                    tr(loc, "速算", "Calc").to_string(),
                ),
            };

            let img = make_omni_icon_image(icon_name, 24, &app_icons);
            let title_lbl = gtk4::Label::new(Some(&primary));
            title_lbl.set_hexpand(true);
            title_lbl.set_halign(gtk4::Align::Start);
            title_lbl.set_ellipsize(pango::EllipsizeMode::End);
            title_lbl.set_single_line_mode(true);

            hbox.append(&img);
            hbox.append(&title_lbl);
            if !badge.is_empty() {
                let badge_lbl = gtk4::Label::new(Some(&badge));
                badge_lbl.add_css_class("nyx-keycap");
                hbox.append(&badge_lbl);
            }
            row.set_child(Some(&hbox));
            self.listbox.append(&row);
        }

        *self.items.borrow_mut() = next_items;

        let target_idx = if preserve_pos {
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
            if preserve_pos {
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
            render_preview_pane(
                &self.preview_box,
                items_b.get(clamped_idx),
                Some(&model.store),
                None,
                active_mode,
                q_str.is_empty(),
                loc,
                &self.tex_cache,
                &app_icons,
                &self.ui_tx,
            );
        } else {
            if let Some(prev_src) = self.preview_debounce_timer.borrow_mut().take() {
                prev_src.remove();
            }
            render_preview_pane(
                &self.preview_box,
                None,
                Some(&model.store),
                None,
                active_mode,
                q_str.is_empty(),
                loc,
                &self.tex_cache,
                &app_icons,
                &self.ui_tx,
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
        let q_empty = self.search_entry.text().trim().is_empty();
        render_preview_pane(
            &self.preview_box,
            Some(selected),
            None,
            Some(payload),
            self.mode.get(),
            q_empty,
            loc,
            &self.tex_cache,
            &self.app_icon_cache.borrow(),
            &self.ui_tx,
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

const fn icon_for_mode(mode: OmniMode) -> &'static str {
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

fn format_relative_time(updated_ms: i64, now_ms: i64, loc: UiLocale) -> String {
    let diff_secs = ((now_ms - updated_ms).max(0)) / 1000;
    if diff_secs < 60 {
        tr(loc, "刚刚", "Just now").to_string()
    } else if diff_secs < 3600 {
        let m = diff_secs / 60;
        match loc {
            UiLocale::ZhCn => format!("{m} 分钟前"),
            UiLocale::EnUs => format!("{m} min ago"),
        }
    } else if diff_secs < 86_400 {
        let h = diff_secs / 3600;
        match loc {
            UiLocale::ZhCn => format!("{h} 小时前"),
            UiLocale::EnUs => format!("{h} hr ago"),
        }
    } else {
        let d = diff_secs / 86_400;
        match loc {
            UiLocale::ZhCn => format!("{d} 天前"),
            UiLocale::EnUs => format!("{d}d ago"),
        }
    }
}

fn resolve_window_icon<'a>(app_id: &str, apps: &'a [DesktopAppEntry]) -> Option<&'a str> {
    let norm = app_id.trim();
    if norm.is_empty() {
        return None;
    }
    let low = norm.to_ascii_lowercase();
    apps.iter()
        .find(|a| {
            a.desktop_id.eq_ignore_ascii_case(norm)
                || a.desktop_id
                    .strip_suffix(".desktop")
                    .is_some_and(|s| s.eq_ignore_ascii_case(norm))
                || a.startup_wm_class
                    .as_deref()
                    .is_some_and(|wm| wm.eq_ignore_ascii_case(norm))
                || a.name_en.to_ascii_lowercase() == low
        })
        .and_then(|a| a.icon.as_deref())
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

fn action_footer(primary: &gtk4::Button, secondary: Option<&gtk4::Button>) -> gtk4::Box {
    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    primary.add_css_class("nyx-action-btn");
    primary.add_css_class("primary");
    primary.set_hexpand(true);
    primary.set_focus_on_click(false);
    btn_row.append(primary);
    if let Some(sec) = secondary {
        sec.add_css_class("nyx-action-btn");
        sec.set_focus_on_click(false);
        btn_row.append(sec);
    }
    btn_row
}

fn activate_omni_item(
    item: &OmniItem,
    secondary_modifier: bool,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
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
    }
}

fn rasterize_app_icon_texture(
    theme: &gtk4::IconTheme,
    renderer: &gtk4::gsk::Renderer,
    icon_name: &str,
) -> Option<gdk4::Texture> {
    if Path::new(icon_name).is_absolute() {
        let pb = gdk4::gdk_pixbuf::Pixbuf::from_file_at_scale(
            icon_name,
            APP_ICON_CACHE_SIZE,
            APP_ICON_CACHE_SIZE,
            true,
        )
        .ok()?;
        let fmt = if pb.has_alpha() {
            gdk4::MemoryFormat::R8g8b8a8
        } else {
            gdk4::MemoryFormat::R8g8b8
        };
        return Some(
            gdk4::MemoryTexture::new(
                pb.width(),
                pb.height(),
                fmt,
                &pb.read_pixel_bytes(),
                pb.rowstride() as usize,
            )
            .upcast::<gdk4::Texture>(),
        );
    }
    let paintable = theme.lookup_icon(
        icon_name,
        &[],
        APP_ICON_CACHE_SIZE,
        1,
        gtk4::TextDirection::None,
        gtk4::IconLookupFlags::empty(),
    );
    let resolved_symbolic = paintable
        .file()
        .and_then(|f| f.basename())
        .is_some_and(|b| {
            let s = b.to_string_lossy();
            s.contains("-symbolic.") || s.ends_with("-symbolic")
        });
    if resolved_symbolic {
        return None;
    }
    let snap = gtk4::Snapshot::new();
    paintable.snapshot(
        &snap,
        f64::from(APP_ICON_CACHE_SIZE),
        f64::from(APP_ICON_CACHE_SIZE),
    );
    let node = snap.to_node()?;
    let bounds = gtk4::graphene::Rect::new(
        0.0,
        0.0,
        APP_ICON_CACHE_SIZE as f32,
        APP_ICON_CACHE_SIZE as f32,
    );
    let gpu_tex = renderer.render_texture(&node, Some(&bounds));
    let mut downloader = gdk4::TextureDownloader::new(&gpu_tex);
    downloader.set_format(gdk4::MemoryFormat::B8g8r8a8Premultiplied);
    let (bytes, stride) = downloader.download_bytes();
    Some(
        gdk4::MemoryTexture::new(
            gpu_tex.width(),
            gpu_tex.height(),
            gdk4::MemoryFormat::B8g8r8a8Premultiplied,
            &bytes,
            stride,
        )
        .upcast::<gdk4::Texture>(),
    )
}

fn make_omni_icon_image(
    icon_name: &str,
    pixel_size: i32,
    app_icons: &BoundedIconCache<gdk4::Texture>,
) -> gtk4::Image {
    let img = if let Some(tex) = app_icons.get(icon_name) {
        gtk4::Image::from_paintable(Some(tex))
    } else {
        gtk4::Image::from_icon_name(icon_name)
    };
    img.set_pixel_size(pixel_size);
    img
}

#[allow(clippy::too_many_arguments)]
fn render_preview_pane(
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
) {
    clear_box_children(preview_box);

    let Some(item) = selected else {
        let empty_text = if query_empty {
            match mode {
                OmniMode::Calc => tr(
                    locale,
                    "输入算式、单位换算或色值，例如 3840/1.25、#39C5BB",
                    "Type an expression, unit conversion, or color, e.g. 3840/1.25, #39C5BB",
                ),
                OmniMode::Clipboard => {
                    tr(locale, "剪贴板历史为空", "Clipboard history is empty")
                }
                OmniMode::Windows => tr(locale, "没有打开的窗口", "No open windows"),
                OmniMode::Apps => tr(
                    locale,
                    "输入关键词搜索应用，或输入算式即时求值",
                    "Type keywords to search apps or a math expression",
                ),
            }
        } else {
            tr(
                locale,
                "无匹配条目 · 输入算式或关键词即时检索",
                "No matching items · Type keywords or a math expression",
            )
        };
        let empty = gtk4::Label::new(Some(empty_text));
        empty.add_css_class("nyx-caption");
        empty.set_wrap(true);
        empty.set_vexpand(true);
        preview_box.append(&empty);
        return;
    };

    let locale_code = locale.as_code();

    match item {
        OmniItem::App(app) => {
            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let icon = make_omni_icon_image(
                app.icon
                    .as_deref()
                    .unwrap_or("application-x-executable-symbolic"),
                36,
                app_icons,
            );
            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let title = gtk4::Label::new(Some(app.localized_name(locale_code)));
            title.add_css_class("nyx-headline");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let sub = gtk4::Label::new(Some(&app.desktop_id));
            sub.add_css_class("nyx-overline");
            sub.set_halign(gtk4::Align::Start);
            col.append(&title);
            col.append(&sub);
            hdr.append(&icon);
            hdr.append(&col);
            preview_box.append(&hdr);

            if let Some(desc) = app.localized_comment(locale_code) {
                let d_lbl = gtk4::Label::new(Some(desc));
                d_lbl.add_css_class("nyx-caption");
                d_lbl.set_wrap(true);
                d_lbl.set_halign(gtk4::Align::Start);
                preview_box.append(&d_lbl);
            }

            let exec_prefix = tr(locale, "启动命令：", "Command: ");
            let exec_card = gtk4::Label::new(Some(&format!("{exec_prefix}{}", app.exec_raw)));
            exec_card.add_css_class("nyx-code-preview");
            exec_card.set_halign(gtk4::Align::Fill);
            exec_card.set_xalign(0.0);
            exec_card.set_ellipsize(pango::EllipsizeMode::End);
            preview_box.append(&exec_card);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let launch_btn = gtk4::Button::with_label(tr(
                locale,
                "启动应用 (Enter)",
                "Launch App (Enter)",
            ));
            {
                let app_c = app.clone();
                let tx_c = tx.clone();
                launch_btn.connect_clicked(move |_| {
                    let _ = tx_c.send(UiEvent::LaunchDesktopApp {
                        app: app_c.clone(),
                        gpu_mode: GpuLaunchMode::Auto,
                    });
                });
            }

            let dgpu_btn =
                gtk4::Button::with_label(tr(locale, "使用独显启动", "Launch on dGPU"));
            {
                let app_c = app.clone();
                let tx_c = tx.clone();
                dgpu_btn.connect_clicked(move |_| {
                    let _ = tx_c.send(UiEvent::LaunchDesktopApp {
                        app: app_c.clone(),
                        gpu_mode: GpuLaunchMode::Dgpu,
                    });
                });
            }
            preview_box.append(&action_footer(&launch_btn, Some(&dgpu_btn)));
        }
        OmniItem::Clipboard(clip) => {
            let pin_suffix = if clip.pinned {
                tr(locale, " · 已置顶", " · Pinned")
            } else {
                ""
            };
            let kind_str = if clip.mime_type.starts_with("image/") {
                tr(locale, "剪贴板图像", "Clipboard Image")
            } else {
                tr(locale, "剪贴板文本", "Clipboard Text")
            };
            let meta_lbl = gtk4::Label::new(Some(&format!(
                "{kind_str} · {}{pin_suffix}",
                format_bytes_human(clip.payload_len)
            )));
            meta_lbl.add_css_class("nyx-overline");
            meta_lbl.set_halign(gtk4::Align::Start);
            preview_box.append(&meta_lbl);

            if clip.mime_type.starts_with("image/") {
                let cached = tex_cache.borrow_mut().get(clip.id);
                if let Some(tex) = cached {
                    let dim_txt = match locale {
                        UiLocale::ZhCn => {
                            format!("像素尺寸：{}px × {}px", tex.width(), tex.height())
                        }
                        UiLocale::EnUs => {
                            format!("Dimensions: {}px × {}px", tex.width(), tex.height())
                        }
                    };
                    let dim_lbl = gtk4::Label::new(Some(&dim_txt));
                    dim_lbl.add_css_class("nyx-tabular");
                    dim_lbl.add_css_class("nyx-caption");
                    dim_lbl.set_halign(gtk4::Align::Start);
                    preview_box.append(&dim_lbl);

                    let pic = gtk4::Picture::for_paintable(&tex);
                    pic.set_content_fit(gtk4::ContentFit::Contain);
                    pic.set_can_shrink(true);
                    pic.set_vexpand(true);
                    preview_box.append(&pic);
                } else {
                    let fetched_owned: Option<Vec<u8>> = if loaded_payload.is_some() {
                        None
                    } else {
                        store.and_then(|s| s.get_clipboard_payload(clip.id).ok().flatten())
                    };
                    let bytes_opt = loaded_payload.or(fetched_owned.as_deref());
                    if let Some(raw_bytes) = bytes_opt {
                        let gbytes = glib::Bytes::from(raw_bytes);
                        match gdk4::Texture::from_bytes(&gbytes) {
                            Ok(tex) => {
                                tex_cache.borrow_mut().insert(clip.id, tex.clone());
                                let dim_txt = match locale {
                                    UiLocale::ZhCn => {
                                        format!("像素尺寸：{}px × {}px", tex.width(), tex.height())
                                    }
                                    UiLocale::EnUs => {
                                        format!("Dimensions: {}px × {}px", tex.width(), tex.height())
                                    }
                                };
                                let dim_lbl = gtk4::Label::new(Some(&dim_txt));
                                dim_lbl.add_css_class("nyx-tabular");
                                dim_lbl.add_css_class("nyx-caption");
                                dim_lbl.set_halign(gtk4::Align::Start);
                                preview_box.append(&dim_lbl);

                                let pic = gtk4::Picture::for_paintable(&tex);
                                pic.set_content_fit(gtk4::ContentFit::Contain);
                                pic.set_can_shrink(true);
                                pic.set_vexpand(true);
                                preview_box.append(&pic);
                            }
                            Err(_) => {
                                let bad = gtk4::Label::new(Some(tr(
                                    locale,
                                    "图像头已损坏或截断，原始字节仍可安全复制",
                                    "Corrupt or truncated image header; raw bytes remain copyable",
                                )));
                                bad.add_css_class("nyx-caption");
                                bad.set_wrap(true);
                                bad.set_vexpand(true);
                                preview_box.append(&bad);
                            }
                        }
                    } else {
                        let _ = tx.send(UiEvent::LoadClipboardPreview(clip.id));
                        let loading = gtk4::Label::new(Some(tr(
                            locale,
                            "正在加载图像预览…",
                            "Loading image preview…",
                        )));
                        loading.add_css_class("nyx-caption");
                        loading.set_vexpand(true);
                        preview_box.append(&loading);
                    }
                }
            } else {
                let fetched_owned: Option<Vec<u8>> =
                    if loaded_payload.is_some() || clip.payload_len > 32 * 1024 {
                        None
                    } else {
                        store.and_then(|s| s.get_clipboard_payload(clip.id).ok().flatten())
                    };
                let bytes_opt = loaded_payload.or(fetched_owned.as_deref());
                let (lossy, total_len): (std::borrow::Cow<'_, str>, usize) =
                    if let Some(raw_bytes) = bytes_opt {
                        let sample_slice = &raw_bytes[..raw_bytes.len().min(16 * 1024)];
                        (String::from_utf8_lossy(sample_slice), raw_bytes.len())
                    } else {
                        if clip.payload_len > 512 {
                            let _ = tx.send(UiEvent::LoadClipboardPreview(clip.id));
                        }
                        (
                            std::borrow::Cow::Borrowed(clip.text_preview.as_deref().unwrap_or("")),
                            clip.payload_len,
                        )
                    };
                let sampled_lines = lossy.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
                let line_suffix = if total_len > lossy.len() { "+" } else { "" };

                let stats_txt = match locale {
                    UiLocale::ZhCn => format!("共 {sampled_lines}{line_suffix} 行"),
                    UiLocale::EnUs => format!("{sampled_lines}{line_suffix} lines"),
                };
                let stats = gtk4::Label::new(Some(&stats_txt));
                stats.add_css_class("nyx-tabular");
                stats.add_css_class("nyx-caption");
                stats.set_halign(gtk4::Align::Start);
                preview_box.append(&stats);

                let clean_trim = lossy.trim();
                if clean_trim.len() <= 32
                    && let Some(eval) = eval_omni_expression(clean_trim)
                    && let Some(ref sw) = eval.color
                {
                    let sw_sub = match locale {
                        UiLocale::ZhCn => format!("sRGB {}, {}, {} · OKLCH 色彩预览", sw.r, sw.g, sw.b),
                        UiLocale::EnUs => eval.subtitle.clone(),
                    };
                    preview_box.append(&build_color_swatch_widget(sw, &sw_sub, locale, tx));
                }

                let sanitized_code: String = lossy
                    .chars()
                    .filter(|&c| c != '\0')
                    .take(MAX_CODE_PREVIEW_CHARS)
                    .collect();

                let scroller = gtk4::ScrolledWindow::new();
                scroller.set_vexpand(true);
                let code_lbl = gtk4::Label::new(Some(&sanitized_code));
                code_lbl.add_css_class("nyx-code-preview");
                code_lbl.set_xalign(0.0);
                code_lbl.set_yalign(0.0);
                code_lbl.set_wrap(true);
                code_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                scroller.set_child(Some(&code_lbl));
                preview_box.append(&scroller);
            }

            let paste_btn = gtk4::Button::with_label(tr(
                locale,
                "自动粘贴 (Enter)",
                "Auto-Paste (Enter)",
            ));
            {
                let row_id = clip.id;
                let mime = clip.mime_type.clone();
                let tx_c = tx.clone();
                paste_btn.connect_clicked(move |_| {
                    let _ = tx_c.send(UiEvent::ActivateClipboardRow {
                        row_id,
                        mime_type: mime.clone(),
                        auto_paste: true,
                    });
                });
            }

            let pin_btn = gtk4::Button::with_label(if clip.pinned {
                tr(locale, "取消置顶", "Unpin")
            } else {
                tr(locale, "置顶 (Ctrl+P)", "Pin (Ctrl+P)")
            });
            {
                let row_id = clip.id;
                let next_pin = !clip.pinned;
                let tx_c = tx.clone();
                pin_btn.connect_clicked(move |_| {
                    let _ = tx_c.send(UiEvent::TogglePinClipboard {
                        row_id,
                        pinned: next_pin,
                    });
                });
            }
            preview_box.append(&action_footer(&paste_btn, Some(&pin_btn)));
        }
        OmniItem::Window(win) => {
            let title = gtk4::Label::new(Some(
                win.title
                    .as_deref()
                    .unwrap_or(tr(locale, "未命名窗口", "Untitled Window")),
            ));
            title.add_css_class("nyx-headline");
            title.set_wrap(true);
            title.set_halign(gtk4::Align::Start);
            preview_box.append(&title);

            let col_pos = win
                .layout
                .pos_in_scrolling_layout
                .map(|[c, r]| match locale {
                    UiLocale::ZhCn => format!("第 {c} 列 · 第 {r} 格"),
                    UiLocale::EnUs => format!("Column {c} · Tile {r}"),
                })
                .unwrap_or_else(|| tr(locale, "浮动窗口层", "Floating Layer").into());

            let ws_disp = win
                .workspace_id
                .map_or_else(|| "-".to_string(), |id| format!("#{id}"));
            let info_txt = match locale {
                UiLocale::ZhCn => format!(
                    "应用标识：{}\nPID：{}\n工作区：{ws_disp}\n空间坐标：{col_pos}\n尺寸：{}px × {}px",
                    win.app_id.as_deref().unwrap_or("-"),
                    win.pid.map_or_else(|| "-".into(), |p| p.to_string()),
                    win.layout.window_size[0],
                    win.layout.window_size[1],
                ),
                UiLocale::EnUs => format!(
                    "App ID: {}\nPID: {}\nWorkspace: {ws_disp}\nPosition: {col_pos}\nSize: {}px × {}px",
                    win.app_id.as_deref().unwrap_or("-"),
                    win.pid.map_or_else(|| "-".into(), |p| p.to_string()),
                    win.layout.window_size[0],
                    win.layout.window_size[1],
                ),
            };
            let info = gtk4::Label::new(Some(&info_txt));
            info.add_css_class("nyx-code-preview");
            info.set_xalign(0.0);
            info.set_vexpand(true);
            preview_box.append(&info);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let focus_btn = gtk4::Button::with_label(tr(
                locale,
                "聚焦此窗口 (Enter)",
                "Focus Window (Enter)",
            ));
            let wid = win.id;
            let tx_c = tx.clone();
            focus_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                let _ = tx_c.send(UiEvent::FocusWindow(wid));
            });
            preview_box.append(&action_footer(&focus_btn, None));
        }
        OmniItem::Calc(res) => {
            let big = gtk4::Label::new(Some(&res.primary_output));
            big.add_css_class("nyx-headline");
            big.add_css_class("nyx-tabular");
            big.set_halign(gtk4::Align::Start);
            preview_box.append(&big);

            let sub_text = format_calc_subtitle_for_locale(res, locale);
            let sub = gtk4::Label::new(Some(&sub_text));
            sub.add_css_class("nyx-code-preview");
            sub.set_wrap(true);
            sub.set_xalign(0.0);
            preview_box.append(&sub);

            if let Some(ref sw) = res.color {
                let sw_sub = match locale {
                    UiLocale::ZhCn => format!("sRGB {}, {}, {}", sw.r, sw.g, sw.b),
                    UiLocale::EnUs => sw.oklch_summary.clone(),
                };
                preview_box.append(&build_color_swatch_widget(sw, &sw_sub, locale, tx));
            }

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let copy_btn = gtk4::Button::with_label(tr(
                locale,
                "复制计算结果 (Enter)",
                "Copy Result (Enter)",
            ));
            let out_txt = res.primary_output.clone();
            let toast_lbl = match locale {
                UiLocale::ZhCn => format!("已复制 {}", res.primary_output),
                UiLocale::EnUs => format!("Copied {}", res.primary_output),
            };
            let tx_c = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyTextAndClose {
                    text: out_txt.clone(),
                    label: toast_lbl.clone(),
                });
            });
            preview_box.append(&action_footer(&copy_btn, None));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ColorSwatchReadouts {
    pub hex: String,
    pub rgb_display: String,
    pub rgb_copy: String,
    pub hsl_tag: String,
    pub hsl_display: String,
    pub hsl_copy: String,
    pub oklch_display: String,
    pub oklch_copy: String,
}

pub(crate) fn format_color_swatch_readouts(
    swatch: &ColorSwatchInfo,
    locale: UiLocale,
) -> ColorSwatchReadouts {
    let alpha_ratio = f64::from(swatch.a) / 255.0;
    let (rgb_display, rgb_copy) = if swatch.a == 255 {
        (
            format!("RGB({}, {}, {})", swatch.r, swatch.g, swatch.b),
            format!("rgb({}, {}, {})", swatch.r, swatch.g, swatch.b),
        )
    } else {
        (
            format!(
                "RGBA({}, {}, {}, {:.2})",
                swatch.r, swatch.g, swatch.b, alpha_ratio
            ),
            format!(
                "rgba({}, {}, {}, {:.2})",
                swatch.r, swatch.g, swatch.b, alpha_ratio
            ),
        )
    };

    let hsl_inner = swatch
        .hsl_summary
        .strip_prefix("HSL(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(&swatch.hsl_summary);
    let hsl_args = hsl_inner.replace('°', "");
    let hsl_copy = if swatch.a == 255 {
        format!("hsl({hsl_args})")
    } else {
        format!("hsla({hsl_args}, {alpha_ratio:.2})")
    };
    let (hsl_tag, hsl_display) = match locale {
        UiLocale::ZhCn => ("色相明度".to_string(), format!("({hsl_inner})")),
        UiLocale::EnUs => ("HSL".to_string(), swatch.hsl_summary.clone()),
    };

    let oklch_inner = swatch
        .oklch_summary
        .strip_prefix("OKLCH(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(&swatch.oklch_summary);
    let oklch_args = oklch_inner.replace([',', '°'], "");
    let oklch_args = oklch_args.split_whitespace().collect::<Vec<_>>().join(" ");
    let oklch_copy = if swatch.a == 255 {
        format!("oklch({oklch_args})")
    } else {
        format!("oklch({oklch_args} / {alpha_ratio:.2})")
    };

    ColorSwatchReadouts {
        hex: swatch.hex.clone(),
        rgb_display,
        rgb_copy,
        hsl_tag,
        hsl_display,
        hsl_copy,
        oklch_display: swatch.oklch_summary.clone(),
        oklch_copy,
    }
}

pub(crate) fn format_calc_subtitle_for_locale(
    res: &OmniEvalResult,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::EnUs => res.subtitle.clone(),
        UiLocale::ZhCn => {
            if let Some(ref sw) = res.color {
                format!("RGB {}, {}, {} · HEX {} · OKLCH 色彩空间", sw.r, sw.g, sw.b, sw.hex)
            } else if !res.subtitle.trim().is_empty()
                && validate_single_language_copy(UiLocale::ZhCn, &res.subtitle).is_ok()
            {
                format!("即时求值 · {}", res.subtitle)
            } else {
                format!("即时算式与进制求值 · 结果 {}", res.primary_output)
            }
        }
    }
}

fn append_swatch_copy_row(
    card: &gtk4::Box,
    tag: &str,
    display_val: &str,
    copy_val: String,
    tooltip: &str,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let tag_lbl = gtk4::Label::new(Some(tag));
    tag_lbl.add_css_class("nyx-overline");
    tag_lbl.set_width_chars(7);
    tag_lbl.set_xalign(0.0);

    let val_lbl = gtk4::Label::new(Some(display_val));
    val_lbl.add_css_class("nyx-caption");
    val_lbl.add_css_class("nyx-tabular");
    val_lbl.set_hexpand(true);
    val_lbl.set_xalign(0.0);
    val_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let copy_btn = gtk4::Button::with_label(tr(locale, "复制", "Copy"));
    copy_btn.add_css_class("nyx-action-btn");
    copy_btn.set_cursor_from_name(Some("pointer"));
    copy_btn.set_tooltip_text(Some(tooltip));
    copy_btn.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    let toast_lbl = match locale {
        UiLocale::ZhCn => format!("已复制 {copy_val}"),
        UiLocale::EnUs => format!("Copied {copy_val}"),
    };
    let tx_c = tx.clone();
    copy_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::CopyTextAndClose {
            text: copy_val.clone(),
            label: toast_lbl.clone(),
        });
    });

    row.append(&tag_lbl);
    row.append(&val_lbl);
    row.append(&copy_btn);
    card.append(&row);
}

fn trace_rounded_rect(cr: &gtk4::cairo::Context, wf: f64, hf: f64, rad: f64) {
    let r = rad.min(wf * 0.5).min(hf * 0.5);
    cr.new_sub_path();
    cr.arc(wf - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(wf - r, hf - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(r, hf - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(r, r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
}

pub(crate) fn swatch_foreground_is_light(r: u8, g: u8, b: u8, a: u8) -> bool {
    let alpha = f64::from(a) / 255.0;
    // Composite against the neutral mid-tone checkerboard backdrop (`#DADEE4`) so translucent
    // swatches always select readable `#HEX` foreground contrast.
    let backdrop = selandia_design::Rgb::new(218, 222, 228);
    let fg = selandia_design::Rgb::new(r, g, b);
    let composited = backdrop.mix(fg, alpha);
    composited.contrast_ratio(selandia_design::Rgb::WHITE)
        >= composited.contrast_ratio(selandia_design::Rgb::BLACK)
}

fn build_color_swatch_widget(
    swatch: &ColorSwatchInfo,
    subtitle: &str,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nyx-bento-card");

    let light_fg = swatch_foreground_is_light(swatch.r, swatch.g, swatch.b, swatch.a);
    let is_translucent = swatch.a < 255;

    let overlay = gtk4::Overlay::new();
    let area = gtk4::DrawingArea::new();
    area.set_content_height(72);
    area.set_hexpand(true);
    let rgba = gdk4::RGBA::new(
        f32::from(swatch.r) / 255.0,
        f32::from(swatch.g) / 255.0,
        f32::from(swatch.b) / 255.0,
        f32::from(swatch.a) / 255.0,
    );
    area.set_draw_func(move |_, cr, w, h| {
        let wf = f64::from(w);
        let hf = f64::from(h);
        trace_rounded_rect(cr, wf, hf, 10.0);
        if is_translucent {
            let _ = cr.save();
            cr.clip_preserve();
            cr.set_source_rgba(0.91, 0.92, 0.94, 1.0);
            let _ = cr.paint();
            cr.set_source_rgba(0.76, 0.78, 0.82, 1.0);
            let tile = 8.0_f64;
            let cols = (wf / tile).ceil() as i32;
            let rows = (hf / tile).ceil() as i32;
            for row in 0..rows {
                for col in 0..cols {
                    if (row + col) % 2 == 1 {
                        cr.rectangle(f64::from(col) * tile, f64::from(row) * tile, tile, tile);
                    }
                }
            }
            let _ = cr.fill();
            let _ = cr.restore();
            trace_rounded_rect(cr, wf, hf, 10.0);
        }
        cr.set_source_rgba(
            f64::from(rgba.red()),
            f64::from(rgba.green()),
            f64::from(rgba.blue()),
            f64::from(rgba.alpha()),
        );
        let _ = cr.fill_preserve();
        cr.set_line_width(1.0);
        if light_fg {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
        } else {
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.16);
        }
        let _ = cr.stroke();
    });
    overlay.set_child(Some(&area));

    let hex_badge = gtk4::Label::new(Some(&swatch.hex));
    hex_badge.add_css_class("nyx-headline");
    hex_badge.add_css_class("nyx-tabular");
    hex_badge.set_halign(gtk4::Align::Center);
    hex_badge.set_valign(gtk4::Align::Center);
    hex_badge.add_css_class(if light_fg {
        "nyx-swatch-fg-light"
    } else {
        "nyx-swatch-fg-dark"
    });
    overlay.add_overlay(&hex_badge);
    card.append(&overlay);

    let sub_lbl = gtk4::Label::new(Some(subtitle));
    sub_lbl.add_css_class("nyx-caption");
    sub_lbl.set_wrap(true);
    sub_lbl.set_halign(gtk4::Align::Start);
    card.append(&sub_lbl);

    let readouts = format_color_swatch_readouts(swatch, locale);
    append_swatch_copy_row(
        &card,
        "HEX",
        &readouts.hex,
        readouts.hex.clone(),
        tr(locale, "复制 HEX", "Copy HEX"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        "RGB",
        &readouts.rgb_display,
        readouts.rgb_copy,
        tr(locale, "复制 RGB", "Copy RGB"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        &readouts.hsl_tag,
        &readouts.hsl_display,
        readouts.hsl_copy,
        tr(locale, "复制色相明度", "Copy HSL"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        "OKLCH",
        &readouts.oklch_display,
        readouts.oklch_copy,
        tr(locale, "复制 OKLCH", "Copy OKLCH"),
        locale,
        tx,
    );

    card
}

#[cfg(test)]
mod tests {
    use selandia_sys::{StateStore, UserDesktopState};
    use tokio::sync::mpsc;

    use super::*;

    #[test]
    fn texture_lru_cache_evicts_oldest_and_calc_mode_detects_equals_prefix() {
        crate::run_on_gtk_test_thread(|| {
            if gtk4::init().is_err() {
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
                .application_id("com.selandianyx.Shell.OmniUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let store = StateStore::open_in_memory().unwrap();
            let model = ShellModel::new(true, store, UserDesktopState::default());
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let omni = OmniRaySurface::new(&app, &model, ui_tx);

            omni.set_query("=2+2", &model);
            assert!(omni.mode_buttons[3].has_css_class("active"));
            assert!(!omni.mode_buttons[0].has_css_class("active"));
            assert_eq!(
                omni.search_entry.primary_icon_name().as_deref(),
                Some("accessories-calculator-symbolic")
            );

            // 3. Verify Ctrl+1..4 shortcuts map cleanly to all 4 OmniMode tabs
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

            // 4. Verify Alt+Return forces dGPU launch in Apps mode cleanly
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

        // Translucent dark color at low alpha composites over light checkerboard -> dark text,
        // while high alpha preserves light foreground text.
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

        // Promote `app-0` as recently used before inserting a new entry beyond cap 256.
        cache.insert("app-0".to_string(), 999);
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);

        cache.insert("new-arch-app".to_string(), 42);
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);
        assert_eq!(cache.get("new-arch-app"), Some(&42));
        assert_eq!(cache.get("app-0"), Some(&999));
        // `app-1` was oldest non-promoted entry, so it got evicted cleanly.
        assert_eq!(cache.get("app-1"), None);

        // Simulate `DesktopAppsUpdated` where half the apps were uninstalled.
        let active_refs: Vec<String> = (128..APP_ICON_CACHE_CAP)
            .map(|i| format!("app-{i}"))
            .chain(std::iter::once("new-arch-app".to_string()))
            .collect();
        let active_set: HashSet<&str> = active_refs.iter().map(String::as_str).collect();
        cache.retain_active(&active_set);
        assert_eq!(cache.len(), 129);
        assert!(cache.get("app-2").is_none());
        assert_eq!(cache.get("app-128"), Some(&128));
        assert_eq!(cache.get("new-arch-app"), Some(&42));
    }
}
