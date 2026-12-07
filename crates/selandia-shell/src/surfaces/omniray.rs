//! Surface 3: `Omni-Ray` (`namespace = "selandia-omniray"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `760 × 480` upper-third floating command & clipboard deck:
//! - Mode switcher (`应用 Apps` | `剪贴板 Clip` | `窗口 Wins` | `速算 Calc`)
//! - Instant search entry (`Up`/`Down`, `Ctrl+J`/`Ctrl+K`, `Tab`, `Enter`, `Shift+Enter`, `Delete`, `Ctrl+P`, `Esc`)
//! - Left `320px` keyboard-navigable result list
//! - Right `440px` **Live Rich Preview Pane**:
//!   - Apps: localized details, categories, `.desktop` exec, Arc B580 dGPU launch button (`DRI_PRIME=1`)
//!   - Clipboard: full scrollable code/text view (clamped safely for 2MiB blobs!), byte/line stats,
//!     RGB/OKLCH color swatch, or safe `gdk4::Texture::from_bytes` scaled image preview + `VirtualKeyboard` auto-paste!
//!   - Windows: live Niri workspace/column coordinates & window focus
//!   - Calc: live `eval_omni_expression` math/hex/unit/color evaluator.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_ipc::{ShellSurface, SurfaceAction};
use selandia_sys::{
    ClipboardRow, ColorSwatchInfo, DesktopAppEntry, GpuLaunchMode, NiriWindow, OmniEvalResult,
    eval_omni_expression, rank_desktop_apps,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{OmniMode, ShellModel, UiEvent, format_bytes_human, now_epoch_ms};
use crate::surfaces::{clear_box_children, clear_listbox_rows, init_layer_window};

const MAX_DISPLAY_RESULTS: usize = 48;
const MAX_CODE_PREVIEW_CHARS: usize = 3072;

#[derive(Debug, Clone)]
enum OmniItem {
    App(Box<DesktopAppEntry>),
    Clipboard(ClipboardRow),
    Window(NiriWindow),
    Calc(OmniEvalResult),
}

pub struct OmniRaySurface {
    pub window: gtk4::ApplicationWindow,
    mode: Rc<Cell<OmniMode>>,
    mode_buttons: [gtk4::Button; 4],
    search_entry: gtk4::Entry,
    list_scroller: gtk4::ScrolledWindow,
    listbox: gtk4::ListBox,
    preview_box: gtk4::Box,
    items: Rc<RefCell<Vec<OmniItem>>>,
    last_render_key: RefCell<Option<(OmniMode, String, u64)>>,
    suppress_entry_signal: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl OmniRaySurface {
    pub fn new(app: &gtk4::Application, _model: &ShellModel, ui_tx: UnboundedSender<UiEvent>) -> Self {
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

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("nyx-omniray");
        card.set_size_request(760, 480);
        card.set_margin_top(16);
        card.set_margin_bottom(16);
        card.set_margin_start(16);
        card.set_margin_end(16);

        let mode = Rc::new(Cell::new(OmniMode::Apps));
        let items: Rc<RefCell<Vec<OmniItem>>> = Rc::new(RefCell::new(Vec::new()));
        let suppress_entry_signal = Rc::new(Cell::new(false));

        // ---------------------------------------------------------------------
        // 1. Mode Switcher Bar + Keyboard Shortcut Hints
        // ---------------------------------------------------------------------
        let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let mode_buttons = OmniMode::ALL.map(|m| {
            let btn = gtk4::Button::with_label(m.label_zh());
            btn.add_css_class("nyx-chip");
            btn.set_cursor_from_name(Some("pointer"));
            top_bar.append(&btn);
            btn
        });

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        top_bar.append(&spacer);

        let hint_lbl = gtk4::Label::new(Some("Tab 切模式 · Enter 执行 · Shift+Enter 独显/仅复制 · Esc 关闭"));
        hint_lbl.add_css_class("nyx-caption");
        top_bar.append(&hint_lbl);
        card.append(&top_bar);

        // ---------------------------------------------------------------------
        // 2. Search Entry
        // ---------------------------------------------------------------------
        let search_entry = gtk4::Entry::new();
        search_entry.add_css_class("nyx-omniray-entry");
        search_entry.set_placeholder_text(Some(
            "搜索应用 / 剪贴板历史 / 窗口，或输入算式如 3840/1.25、#39C5BB、72F in C…",
        ));
        card.append(&search_entry);

        // ---------------------------------------------------------------------
        // 3. Split Body: Left `320px` List + Right `440px` Rich Preview Pane
        // ---------------------------------------------------------------------
        let split_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        split_row.set_vexpand(true);

        let list_scroller = gtk4::ScrolledWindow::new();
        list_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        list_scroller.set_size_request(312, -1);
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

        outer.append(&card);
        window.set_child(Some(&outer));

        // Wire row selection -> Live Rich Preview Pane
        {
            let items_ref = Rc::clone(&items);
            let prev_ref = preview_box.clone();
            let tx = ui_tx.clone();
            listbox.connect_row_selected(move |_, row_opt| {
                let idx = row_opt.and_then(|r| usize::try_from(r.index()).ok());
                let borrowed = items_ref.borrow();
                let selected = idx.and_then(|i| borrowed.get(i));
                render_preview_pane(&prev_ref, selected, &tx);
            });
        }

        // Double-click row activates primary action
        {
            let items_ref = Rc::clone(&items);
            let tx = ui_tx.clone();
            listbox.connect_row_activated(move |_, row| {
                if let Ok(idx) = usize::try_from(row.index())
                    && let Some(item) = items_ref.borrow().get(idx)
                {
                    activate_omni_item(item, false, &tx);
                }
            });
        }

        // Mode button clicks
        for (idx, m) in OmniMode::ALL.into_iter().enumerate() {
            let tx = ui_tx.clone();
            mode_buttons[idx].connect_clicked(move |_| {
                let _ = tx.send(UiEvent::OpenOmni(m));
            });
        }

        // Capture phase keyboard controller on window so `Up/Down`, `Ctrl+J/K`, `Tab`, `Enter`,
        // `Shift+Enter`, `Delete`, `Ctrl+P`, and `Escape` work while `search_entry` keeps focus!
        {
            let listbox_ref = listbox.clone();
            let items_ref = Rc::clone(&items);
            let mode_ref = Rc::clone(&mode);
            let tx = ui_tx.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _keycode, state| {
                let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
                let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);

                if keyval == gdk4::Key::Escape {
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::Launcher,
                        action: SurfaceAction::Close,
                    });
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
                    step_listbox_selection(&listbox_ref, items_ref.borrow().len(), 1);
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Up
                    || (ctrl && (keyval == gdk4::Key::k || keyval == gdk4::Key::p))
                {
                    // Note: Ctrl+P in Clipboard mode toggles pin unless Ctrl+K is used; keep Up & Ctrl+K for up,
                    // and handle Ctrl+P pin in Clipboard mode!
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
                    step_listbox_selection(&listbox_ref, items_ref.borrow().len(), -1);
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Delete && mode_ref.get() == OmniMode::Clipboard {
                    if let Some(row) = listbox_ref.selected_row()
                        && let Ok(idx) = usize::try_from(row.index())
                        && let Some(OmniItem::Clipboard(clip)) = items_ref.borrow().get(idx)
                    {
                        let _ = tx.send(UiEvent::DeleteClipboardRow(clip.id));
                    }
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter {
                    if let Some(row) = listbox_ref.selected_row()
                        && let Ok(idx) = usize::try_from(row.index())
                        && let Some(item) = items_ref.borrow().get(idx)
                    {
                        activate_omni_item(item, shift || ctrl, &tx);
                    }
                    return glib::Propagation::Stop;
                }

                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        Self {
            window,
            mode,
            mode_buttons,
            search_entry,
            list_scroller,
            listbox,
            preview_box,
            items,
            last_render_key: RefCell::new(None),
            suppress_entry_signal,
            ui_tx,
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

    pub fn current_mode(&self) -> OmniMode {
        self.mode.get()
    }

    pub fn set_mode_and_reset_query(&self, new_mode: OmniMode, reset_query: bool) {
        self.mode.set(new_mode);
        for (i, m) in OmniMode::ALL.into_iter().enumerate() {
            if m == new_mode {
                self.mode_buttons[i].add_css_class("active");
            } else {
                self.mode_buttons[i].remove_css_class("active");
            }
        }
        if reset_query {
            self.suppress_entry_signal.set(true);
            self.search_entry.set_text("");
            self.suppress_entry_signal.set(false);
        }
        let _ = self.search_entry.grab_focus();
    }

    /// Refresh results & preview pane from `ShellModel` according to current `mode` and `search_entry` text.
    pub fn refresh_results(&self, model: &ShellModel) {
        for (i, m) in OmniMode::ALL.into_iter().enumerate() {
            if m == self.mode.get() {
                self.mode_buttons[i].add_css_class("active");
            } else {
                self.mode_buttons[i].remove_css_class("active");
            }
        }

        let query = self.search_entry.text();
        let q_str = query.as_str().trim();
        let active_mode = if q_str.starts_with('=') {
            OmniMode::Calc
        } else {
            self.mode.get()
        };

        let next_key = (active_mode, q_str.to_string(), model.omni_data_gen);
        if *self.last_render_key.borrow() == Some(next_key.clone())
            && !self.items.borrow().is_empty()
        {
            if self.listbox.selected_row().is_none()
                && let Some(first_row) = self.listbox.row_at_index(0)
            {
                self.listbox.select_row(Some(&first_row));
            }
            return;
        }
        *self.last_render_key.borrow_mut() = Some(next_key);

        let mut next_items: Vec<OmniItem> = Vec::with_capacity(MAX_DISPLAY_RESULTS);

        // Always surface an inline calculator/color hit at the top if query evaluates!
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
                if let Ok(rows) = model.store.search_clipboard(q_str, MAX_DISPLAY_RESULTS) {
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
            OmniMode::Calc => {
                if next_items.is_empty()
                    && let Some(sample) = eval_omni_expression("3840 / 1.25")
                {
                    next_items.push(OmniItem::Calc(sample));
                }
            }
        }

        clear_listbox_rows(&self.listbox);
        let locale = &model.user_state.language.ui_language;

        for item in &next_items {
            let row = gtk4::ListBoxRow::new();
            row.add_css_class("nyx-omniray-row");
            let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

            let (icon_name, primary, badge) = match item {
                OmniItem::App(app) => (
                    app.icon
                        .as_deref()
                        .unwrap_or("application-x-executable-symbolic"),
                    app.localized_name(locale).to_string(),
                    if app.prefers_dgpu {
                        "dGPU".to_string()
                    } else {
                        "App".to_string()
                    },
                ),
                OmniItem::Clipboard(clip) => {
                    let label = if clip.mime_type.starts_with("image/") {
                        match clip.dimensions() {
                            Some((w, h)) => format!("图像 {w}×{h} ({})", format_bytes_human(clip.payload.len())),
                            None => format!("图像数据 ({})", format_bytes_human(clip.payload.len())),
                        }
                    } else {
                        let raw_prev = clip.text_preview.as_deref().unwrap_or("");
                        let one_line: String = raw_prev
                            .chars()
                            .map(|c| if c == '\n' || c == '\r' || c == '\0' { ' ' } else { c })
                            .take(44)
                            .collect();
                        if one_line.trim().is_empty() {
                            format!("二进制数据 ({})", format_bytes_human(clip.payload.len()))
                        } else {
                            one_line
                        }
                    };
                    let icon = if clip.mime_type.starts_with("image/") {
                        "image-x-generic-symbolic"
                    } else {
                        "edit-paste-symbolic"
                    };
                    let pin_tag = if clip.pinned { "置顶" } else { "复制" };
                    (icon, label, pin_tag.to_string())
                }
                OmniItem::Window(win) => {
                    let title = win
                        .title
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .or(win.app_id.as_deref())
                        .unwrap_or("Wayland Window");
                    let ws_tag = win
                        .workspace_id
                        .map(|id| format!("WS#{id}"))
                        .unwrap_or_else(|| "浮动".into());
                    ("preferences-system-windows-symbolic", title.to_string(), ws_tag)
                }
                OmniItem::Calc(res) => (
                    "accessories-calculator-symbolic",
                    format!("= {}", res.primary_output),
                    "速算".to_string(),
                ),
            };

            let img = gtk4::Image::from_icon_name(icon_name);
            img.set_pixel_size(18);
            let title_lbl = gtk4::Label::new(Some(&primary));
            title_lbl.set_hexpand(true);
            title_lbl.set_halign(gtk4::Align::Start);
            title_lbl.set_ellipsize(pango::EllipsizeMode::End);
            title_lbl.set_single_line_mode(true);

            let badge_lbl = gtk4::Label::new(Some(&badge));
            badge_lbl.add_css_class("nyx-keycap");

            hbox.append(&img);
            hbox.append(&title_lbl);
            hbox.append(&badge_lbl);
            row.set_child(Some(&hbox));
            self.listbox.append(&row);
        }

        *self.items.borrow_mut() = next_items;

        if let Some(first_row) = self.listbox.row_at_index(0) {
            self.listbox.select_row(Some(&first_row));
        } else {
            render_preview_pane(&self.preview_box, None, &self.ui_tx);
        }
    }

    /// Handle deterministic `MonkeyAction::SyntheticKey` without requiring Wayland seat focus.
    pub fn handle_synthetic_key(&self, keyval: u32, modifiers: u32, model: &ShellModel) -> bool {
        let ctrl = (modifiers & 4) != 0;
        let shift = (modifiers & 1) != 0;
        match keyval {
            0xff1b => {
                // Escape -> signal caller to close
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
                step_listbox_selection(&self.listbox, self.items.borrow().len(), -1);
            }
            0xff54 => {
                step_listbox_selection(&self.listbox, self.items.borrow().len(), 1);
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

fn step_listbox_selection(listbox: &gtk4::ListBox, total: usize, delta: i32) {
    if total == 0 {
        return;
    }
    let cur = listbox
        .selected_row()
        .map_or(0_i32, |r| r.index().max(0));
    let next = (cur + delta).rem_euclid(total as i32);
    if let Some(row) = listbox.row_at_index(next) {
        listbox.select_row(Some(&row));
    }
}

fn activate_omni_item(item: &OmniItem, secondary_modifier: bool, tx: &UnboundedSender<UiEvent>) {
    match item {
        OmniItem::App(app) => {
            let gpu_mode = if secondary_modifier {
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
                payload: clip.payload.clone(),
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
            let _ = tx.send(UiEvent::CopyTextAndClose {
                text: res.primary_output.clone(),
                label: format!("已复制结果 {}", res.primary_output),
            });
        }
    }
}

fn render_preview_pane(
    preview_box: &gtk4::Box,
    selected: Option<&OmniItem>,
    tx: &UnboundedSender<UiEvent>,
) {
    clear_box_children(preview_box);

    let Some(item) = selected else {
        let empty = gtk4::Label::new(Some("无匹配条目 · 输入算式或关键词即时检索"));
        empty.add_css_class("nyx-caption");
        empty.set_vexpand(true);
        preview_box.append(&empty);
        return;
    };

    match item {
        OmniItem::App(app) => {
            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let icon = gtk4::Image::from_icon_name(
                app.icon
                    .as_deref()
                    .unwrap_or("application-x-executable-symbolic"),
            );
            icon.set_pixel_size(36);
            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let title = gtk4::Label::new(Some(app.localized_name("zh_CN")));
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

            if let Some(desc) = app.localized_comment("zh_CN") {
                let d_lbl = gtk4::Label::new(Some(desc));
                d_lbl.add_css_class("nyx-caption");
                d_lbl.set_wrap(true);
                d_lbl.set_halign(gtk4::Align::Start);
                preview_box.append(&d_lbl);
            }

            let exec_card = gtk4::Label::new(Some(&format!("Exec: {}", app.exec_raw)));
            exec_card.add_css_class("nyx-code-preview");
            exec_card.set_halign(gtk4::Align::Fill);
            exec_card.set_xalign(0.0);
            exec_card.set_ellipsize(pango::EllipsizeMode::End);
            preview_box.append(&exec_card);

            if !app.categories.is_empty() {
                let cats = gtk4::Label::new(Some(&format!(
                    "分类: {}",
                    app.categories.iter().take(5).cloned().collect::<Vec<_>>().join(" · ")
                )));
                cats.add_css_class("nyx-caption");
                cats.set_halign(gtk4::Align::Start);
                preview_box.append(&cats);
            }

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let launch_btn = gtk4::Button::with_label("启动应用 (Enter)");
            launch_btn.add_css_class("nyx-action-btn");
            launch_btn.add_css_class("primary");
            launch_btn.set_hexpand(true);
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

            let dgpu_btn = gtk4::Button::with_label("Arc B580 独显启动");
            dgpu_btn.add_css_class("nyx-action-btn");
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
            btn_row.append(&launch_btn);
            btn_row.append(&dgpu_btn);
            preview_box.append(&btn_row);
        }
        OmniItem::Clipboard(clip) => {
            let meta_lbl = gtk4::Label::new(Some(&format!(
                "{} · {}{}",
                clip.mime_type,
                format_bytes_human(clip.payload.len()),
                if clip.pinned { " · ★ 已置顶" } else { "" }
            )));
            meta_lbl.add_css_class("nyx-overline");
            meta_lbl.set_halign(gtk4::Align::Start);
            preview_box.append(&meta_lbl);

            if clip.mime_type.starts_with("image/") {
                let gbytes = glib::Bytes::from(&clip.payload);
                match gdk4::Texture::from_bytes(&gbytes) {
                    Ok(tex) => {
                        let dim_txt = format!("像素尺寸: {} × {} px", tex.width(), tex.height());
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
                        let bad = gtk4::Label::new(Some(
                            "图像头已损坏或截断 — 已安全隔离解码，原始字节仍可复制",
                        ));
                        bad.add_css_class("nyx-caption");
                        bad.set_wrap(true);
                        bad.set_vexpand(true);
                        preview_box.append(&bad);
                    }
                }
            } else {
                // Sample bounded prefix for preview & stats without scanning or cloning multi-megabyte blobs!
                let sample_slice = &clip.payload[..clip.payload.len().min(16 * 1024)];
                let lossy = String::from_utf8_lossy(sample_slice);
                let sampled_lines = sample_slice.iter().filter(|&&b| b == b'\n').count() + 1;
                let line_suffix = if clip.payload.len() > sample_slice.len() {
                    "+"
                } else {
                    ""
                };

                let stats = gtk4::Label::new(Some(&format!(
                    "字节: {} B · 行数: {}{} 行",
                    clip.payload.len(),
                    sampled_lines,
                    line_suffix
                )));
                stats.add_css_class("nyx-tabular");
                stats.add_css_class("nyx-caption");
                stats.set_halign(gtk4::Align::Start);
                preview_box.append(&stats);

                // Render live Color Swatch when clipboard text is a color code!
                let clean_trim = lossy.trim();
                if clean_trim.len() <= 32
                    && let Some(eval) = eval_omni_expression(clean_trim)
                    && let Some(ref sw) = eval.color
                {
                    preview_box.append(&build_color_swatch_widget(sw, &eval.subtitle));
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

            let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let paste_btn = gtk4::Button::with_label("自动粘贴 (Enter)");
            paste_btn.add_css_class("nyx-action-btn");
            paste_btn.add_css_class("primary");
            paste_btn.set_hexpand(true);
            {
                let row_id = clip.id;
                let mime = clip.mime_type.clone();
                let bytes = clip.payload.clone();
                let tx_c = tx.clone();
                paste_btn.connect_clicked(move |_| {
                    let _ = tx_c.send(UiEvent::ActivateClipboardRow {
                        row_id,
                        mime_type: mime.clone(),
                        payload: bytes.clone(),
                        auto_paste: true,
                    });
                });
            }

            let pin_btn = gtk4::Button::with_label(if clip.pinned { "取消置顶" } else { "置顶 (Ctrl+P)" });
            pin_btn.add_css_class("nyx-action-btn");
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
            btn_row.append(&paste_btn);
            btn_row.append(&pin_btn);
            preview_box.append(&btn_row);
        }
        OmniItem::Window(win) => {
            let title = gtk4::Label::new(Some(
                win.title.as_deref().unwrap_or("未命名窗口"),
            ));
            title.add_css_class("nyx-section-title");
            title.set_wrap(true);
            title.set_halign(gtk4::Align::Start);
            preview_box.append(&title);

            let col_pos = win
                .layout
                .pos_in_scrolling_layout
                .map(|[c, r]| format!("第 {c} 列 · 第 {r} 格"))
                .unwrap_or_else(|| "浮动层 (Floating)".into());

            let info = gtk4::Label::new(Some(&format!(
                "App ID: {}\nPID: {}\n工作区 ID: {:?}\n空间坐标: {}\n尺寸: {} × {} px",
                win.app_id.as_deref().unwrap_or("-"),
                win.pid.map_or_else(|| "-".into(), |p| p.to_string()),
                win.workspace_id,
                col_pos,
                win.layout.window_size[0],
                win.layout.window_size[1],
            )));
            info.add_css_class("nyx-code-preview");
            info.set_xalign(0.0);
            info.set_vexpand(true);
            preview_box.append(&info);

            let focus_btn = gtk4::Button::with_label("聚焦此窗口 (Enter)");
            focus_btn.add_css_class("nyx-action-btn");
            focus_btn.add_css_class("primary");
            let wid = win.id;
            let tx_c = tx.clone();
            focus_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                let _ = tx_c.send(UiEvent::FocusWindow(wid));
            });
            preview_box.append(&focus_btn);
        }
        OmniItem::Calc(res) => {
            let big = gtk4::Label::new(Some(&res.primary_output));
            big.add_css_class("nyx-headline");
            big.add_css_class("nyx-tabular");
            big.set_halign(gtk4::Align::Start);
            preview_box.append(&big);

            let sub = gtk4::Label::new(Some(&res.subtitle));
            sub.add_css_class("nyx-code-preview");
            sub.set_wrap(true);
            sub.set_xalign(0.0);
            preview_box.append(&sub);

            if let Some(ref sw) = res.color {
                preview_box.append(&build_color_swatch_widget(sw, &sw.oklch_summary));
            }

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let copy_btn = gtk4::Button::with_label("复制计算结果 (Enter)");
            copy_btn.add_css_class("nyx-action-btn");
            copy_btn.add_css_class("primary");
            let out_txt = res.primary_output.clone();
            let tx_c = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyTextAndClose {
                    text: out_txt.clone(),
                    label: format!("已复制 {}", out_txt),
                });
            });
            preview_box.append(&copy_btn);
        }
    }
}

fn build_color_swatch_widget(swatch: &ColorSwatchInfo, subtitle: &str) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nyx-bento-card");

    let area = gtk4::DrawingArea::new();
    area.set_content_width(48);
    area.set_content_height(48);
    let (r, g, b, a) = (
        f64::from(swatch.r) / 255.0,
        f64::from(swatch.g) / 255.0,
        f64::from(swatch.b) / 255.0,
        f64::from(swatch.a) / 255.0,
    );
    area.set_draw_func(move |_, cr, w, h| {
        cr.set_source_rgba(r, g, b, a);
        cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
        let _ = cr.fill();
    });

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let hex_lbl = gtk4::Label::new(Some(&swatch.hex));
    hex_lbl.add_css_class("nyx-tabular");
    hex_lbl.set_halign(gtk4::Align::Start);
    let sub_lbl = gtk4::Label::new(Some(subtitle));
    sub_lbl.add_css_class("nyx-caption");
    sub_lbl.set_wrap(true);
    sub_lbl.set_halign(gtk4::Align::Start);
    col.append(&hex_lbl);
    col.append(&sub_lbl);

    row.append(&area);
    row.append(&col);
    row
}
