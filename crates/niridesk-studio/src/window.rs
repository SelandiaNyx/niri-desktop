//! `1280×840` (monitor-adaptive `960×640..1280×840`) Editorial Asymmetric `AdwApplicationWindow`
//! (`org.niridesk.Studio`):
//! - Fixed `240px` Left Navigation Rail grouped into human sections (Overview / Everyday /
//!   Connectivity & Performance / System & Internals) with crisp symbolic icons + single-line status strip
//! - Strict single-language UI (`UiLocale::ZhCn` pure Chinese vs `UiLocale::EnUs` pure English)
//!   with instant live in-place language re-rendering and async system hydration
//! - Instant `Ctrl+K` Command & Setting Jump Bar overlay
//! - `WidgetPaintable` + GSK `render_texture` + `gdk4::Texture::save_to_png` pixel-exact capture
//!
//! **Rail invariant**: group header rows are real `gtk4::ListBoxRow`s that are non-selectable,
//! non-activatable and non-focusable. Row index <-> `StudioTab` resolution therefore NEVER uses
//! arithmetic on `StudioTab::ALL`; it always goes through the `row_index -> StudioTab` and
//! `StudioTab -> ListBoxRow` maps rebuilt together with the rows, so a header row can never be
//! mistaken for a page or cause an out-of-bounds lookup.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gdk4::prelude::*;
use gtk4::gsk::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::{CornerProfile, tr, validate_single_language_copy};
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, StudioTab, UiLocale};

use crate::STUDIO_DOMAINS;
use crate::StudioDomainDescriptor;
use crate::domains::DomainCoordinator;
use crate::domains::appearance::build_appearance_domain;
use crate::domains::audio_capture::build_audio_capture_domain;
use crate::domains::configs_audit::build_configs_audit_domain;
use crate::domains::display_input::build_display_input_domain;
use crate::domains::home_dashboard::build_home_dashboard_domain;
use crate::domains::network_remote::build_network_remote_domain;
use crate::domains::notifications_keybinds::build_notifications_keybinds_domain;
use crate::domains::packages_security::build_packages_security_domain;
use crate::domains::performance_gaming::build_performance_gaming_domain;
use crate::domains::storage_services::build_storage_services_domain;
use crate::domains::wallpapers::build_wallpapers_domain;
use crate::domains::{configure_ellipsize, safe_icon, set_pointer};
use crate::i18n_helpers::localize_gtk_stock_chrome;
use crate::runtime::{StudioInitialData, StudioRuntime};
use crate::search_jump::{
    JumpAction, JumpItem, ScoredJumpItem, build_jump_catalog, search_jump_catalog,
};
use crate::style::{archetype_css_class, generate_studio_css};

pub const STUDIO_WINDOW_WIDTH: i32 = 1280;
pub const STUDIO_WINDOW_HEIGHT: i32 = 840;
pub const STUDIO_MIN_WIDTH: i32 = 960;
pub const STUDIO_MIN_HEIGHT: i32 = 640;
pub const LEFT_RAIL_WIDTH: i32 = 240;

/// Compute monitor-adaptive logical window dimensions clamped to `960×640 .. 1280×840`
/// (`70%` width × `80%` height of the largest connected monitor, falling back to `1280×840`
/// in headless/offscreen runs) so Studio fits 1366×768 laptops as well as 1440p/4K displays.
pub fn compute_adaptive_window_size() -> (i32, i32) {
    let mut best_w = 0_i32;
    let mut best_h = 0_i32;
    if let Some(display) = gdk4::Display::default() {
        let monitors = display.monitors();
        for idx in 0..monitors.n_items() {
            if let Some(obj) = monitors.item(idx)
                && let Ok(mon) = obj.downcast::<gdk4::Monitor>()
            {
                let geom = mon.geometry();
                if geom.width() * geom.height() > best_w * best_h {
                    best_w = geom.width();
                    best_h = geom.height();
                }
            }
        }
    }
    if best_w <= 0 || best_h <= 0 {
        return (STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT);
    }
    let w = ((f64::from(best_w) * 0.70).round() as i32)
        .clamp(STUDIO_MIN_WIDTH, STUDIO_WINDOW_WIDTH);
    let h = ((f64::from(best_h) * 0.80).round() as i32)
        .clamp(STUDIO_MIN_HEIGHT, STUDIO_WINDOW_HEIGHT);
    (w, h)
}

pub type ToggleJumpFn = Rc<dyn Fn(Option<&str>)>;
type RefreshJumpLocaleFn = Rc<dyn Fn(UiLocale)>;
type CloseJumpFn = Rc<dyn Fn()>;
type NavigateCardFn = Rc<dyn Fn(StudioTab, &str, bool)>;
type RecordHistoryFn = Rc<dyn Fn(StudioTab, Option<&str>)>;
type ScreenshotStep = (&'static str, Box<dyn Fn(&StudioShell, &StudioRuntime)>);

/// Human section groups of the navigation rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavGroup {
    /// Personalize & media: appearance, wallpapers, displays/input, audio/capture.
    Everyday,
    /// Network & performance.
    ConnectPerf,
    /// Storage, software, notifications, configs — the deeper system layers.
    System,
}

impl NavGroup {
    pub const fn title(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Everyday, UiLocale::ZhCn) => "日常体验",
            (Self::ConnectPerf, UiLocale::ZhCn) => "连接与性能",
            (Self::System, UiLocale::ZhCn) => "系统与底层",
            (Self::Everyday, UiLocale::EnUs) => "Personalize & Media",
            (Self::ConnectPerf, UiLocale::EnUs) => "Network & Performance",
            (Self::System, UiLocale::EnUs) => "System & Internals",
        }
    }
}

/// One row of the grouped navigation rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavEntry {
    /// Non-selectable, non-activatable section header row.
    Header(NavGroup),
    /// Selectable page row.
    Page(StudioTab),
}

/// Rail layout, top to bottom. `Home` sits alone at the top without a header.
pub const NAV_LAYOUT: [NavEntry; 14] = [
    NavEntry::Page(StudioTab::Home),
    NavEntry::Header(NavGroup::Everyday),
    NavEntry::Page(StudioTab::Appearance),
    NavEntry::Page(StudioTab::Wallpapers),
    NavEntry::Page(StudioTab::DisplayInput),
    NavEntry::Page(StudioTab::AudioCapture),
    NavEntry::Header(NavGroup::ConnectPerf),
    NavEntry::Page(StudioTab::NetworkRemote),
    NavEntry::Page(StudioTab::PerformanceGaming),
    NavEntry::Header(NavGroup::System),
    NavEntry::Page(StudioTab::StorageServices),
    NavEntry::Page(StudioTab::PackagesSecurity),
    NavEntry::Page(StudioTab::NotificationsKeybinds),
    NavEntry::Page(StudioTab::ConfigsAudit),
];

/// Descriptor lookup by tab (never by positional arithmetic).
pub fn domain_descriptor(tab: StudioTab) -> &'static StudioDomainDescriptor {
    STUDIO_DOMAINS
        .iter()
        .find(|d| d.tab == tab)
        .unwrap_or(&STUDIO_DOMAINS[0])
}

/// Soft pastel category badge tone class for each Studio sidebar domain icon
/// (5 low-saturation semantic families aiding effortless visual scanning without neon fatigue).
pub(crate) const fn nav_badge_tone_class(tab: StudioTab) -> &'static str {
    match tab {
        StudioTab::Home | StudioTab::Appearance | StudioTab::Wallpapers => "tone-accent",
        StudioTab::DisplayInput | StudioTab::NetworkRemote => "tone-sky",
        StudioTab::AudioCapture | StudioTab::NotificationsKeybinds => "tone-mint",
        StudioTab::PerformanceGaming | StudioTab::StorageServices => "tone-peach",
        StudioTab::PackagesSecurity | StudioTab::ConfigsAudit => "tone-mauve",
    }
}

/// Keyboard shortcut shown in each rail row tooltip.
pub const fn tab_shortcut_label(tab: StudioTab) -> &'static str {
    match tab {
        StudioTab::Home => "Alt+Home",
        StudioTab::Appearance => "Ctrl+1",
        StudioTab::Wallpapers => "Ctrl+2",
        StudioTab::DisplayInput => "Ctrl+3",
        StudioTab::AudioCapture => "Ctrl+4",
        StudioTab::NetworkRemote => "Ctrl+5",
        StudioTab::PerformanceGaming => "Ctrl+6",
        StudioTab::StorageServices => "Ctrl+7",
        StudioTab::PackagesSecurity => "Ctrl+8",
        StudioTab::NotificationsKeybinds => "Ctrl+9",
        StudioTab::ConfigsAudit => "Ctrl+0",
    }
}

type RowTabMap = Rc<RefCell<HashMap<i32, StudioTab>>>;
type TabRowMap = Rc<RefCell<HashMap<StudioTab, gtk4::ListBoxRow>>>;

const MAX_NAV_HISTORY: usize = 32;

/// One visited Studio navigation destination (`(StudioTab, optional card anchor)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NavLocation {
    pub tab: StudioTab,
    pub card_id: Option<String>,
}

/// Bounded browser-style Back/Forward navigation history (`Alt+Left` / `Alt+Right` / Mouse 8 & 9).
#[derive(Debug, Clone)]
pub(crate) struct NavHistory {
    entries: Vec<NavLocation>,
    cursor: usize,
    replaying: bool,
}

impl NavHistory {
    pub(crate) fn new(initial_tab: StudioTab) -> Self {
        Self {
            entries: vec![NavLocation {
                tab: initial_tab,
                card_id: None,
            }],
            cursor: 0,
            replaying: false,
        }
    }

    pub(crate) fn replace_current(&mut self, tab: StudioTab, card_id: Option<String>) {
        if let Some(slot) = self.entries.get_mut(self.cursor) {
            *slot = NavLocation { tab, card_id };
        } else {
            self.entries.push(NavLocation { tab, card_id });
            self.cursor = self.entries.len().saturating_sub(1);
        }
    }

    pub(crate) fn push(&mut self, tab: StudioTab, card_id: Option<String>) {
        if self.replaying {
            return;
        }
        let next = NavLocation { tab, card_id };
        if self.entries.get(self.cursor) == Some(&next) {
            return;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(next);
        if self.entries.len() > MAX_NAV_HISTORY {
            let excess = self.entries.len() - MAX_NAV_HISTORY;
            self.entries.drain(0..excess);
        }
        self.cursor = self.entries.len().saturating_sub(1);
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.cursor > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    pub(crate) fn back_target(&self) -> Option<&NavLocation> {
        self.cursor.checked_sub(1).and_then(|i| self.entries.get(i))
    }

    pub(crate) fn go_back(&mut self) -> Option<NavLocation> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        self.entries.get(self.cursor).cloned()
    }

    pub(crate) fn go_forward(&mut self) -> Option<NavLocation> {
        if self.cursor + 1 >= self.entries.len() {
            return None;
        }
        self.cursor += 1;
        self.entries.get(self.cursor).cloned()
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

fn format_back_button_tooltip(prev_tab: Option<StudioTab>, loc: UiLocale) -> String {
    match prev_tab {
        Some(tab) => {
            let target_title = domain_descriptor(tab).title(loc);
            match loc {
                UiLocale::ZhCn => format!("返回 {target_title}（快捷键 Alt + ←）"),
                UiLocale::EnUs => format!("Back to {target_title} (Alt+Left)"),
            }
        }
        None => tr(
            loc,
            "暂无上一页历史（快捷键 Alt + ←）",
            "No previous page (Alt+Left)",
        )
        .to_string(),
    }
}

/// Live handle to the constructed Studio window, 11-page switcher, locale switcher,
/// async hydration applier, and `Ctrl+K` Jump Bar.
#[derive(Clone)]
pub struct StudioShell {
    pub window: libadwaita::ApplicationWindow,
    pub stack: gtk4::Stack,
    pub nav_list: gtk4::ListBox,
    pub coord: DomainCoordinator,
    pub css_provider: gtk4::CssProvider,
    switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    navigate_card_fn: NavigateCardFn,
    go_back_fn: Rc<dyn Fn() -> bool>,
    go_forward_fn: Rc<dyn Fn() -> bool>,
    can_go_back_fn: Rc<dyn Fn() -> bool>,
    can_go_forward_fn: Rc<dyn Fn() -> bool>,
    history_len_fn: Rc<dyn Fn() -> usize>,
    toggle_jump_fn: ToggleJumpFn,
    set_locale_fn: Rc<dyn Fn(UiLocale)>,
    apply_hydrated_fn: Rc<dyn Fn(StudioInitialData)>,
}

impl StudioShell {
    pub fn switch_tab(&self, tab: StudioTab) {
        (self.switch_tab_fn)(tab);
    }

    /// Switch to `tab`, record navigation history, auto-reveal any owning in-page sub-tab,
    /// scroll to `card_id`, and flash its highlight (preserving the jump across fast-init ->
    /// async hydration rebuilds).
    pub fn navigate_to_card(&self, tab: StudioTab, card_id: &str) {
        (self.navigate_card_fn)(tab, card_id, false);
    }

    /// Cold-start variant of [`Self::navigate_to_card`] that seeds the initial history entry
    /// with `(tab, Some(card_id))` instead of leaving an extra `(tab, None)` entry behind it.
    pub(crate) fn navigate_to_initial_card(&self, tab: StudioTab, card_id: &str) {
        (self.navigate_card_fn)(tab, card_id, true);
    }

    /// Alias for [`Self::navigate_to_card`] supporting external deep-jump command buses.
    pub fn jump_to_card(&self, tab: StudioTab, card_id: &str) {
        self.navigate_to_card(tab, card_id);
    }

    pub fn go_back(&self) -> bool {
        (self.go_back_fn)()
    }

    pub fn go_forward(&self) -> bool {
        (self.go_forward_fn)()
    }

    pub fn can_go_back(&self) -> bool {
        (self.can_go_back_fn)()
    }

    pub fn can_go_forward(&self) -> bool {
        (self.can_go_forward_fn)()
    }

    pub fn history_len(&self) -> usize {
        (self.history_len_fn)()
    }

    pub fn open_jump_bar(&self, query: Option<&str>) {
        (self.toggle_jump_fn)(query);
    }

    /// Immediately switch Studio's active `UiLocale`, re-render all 11 pages + navigation rail
    /// + headerbar + `Ctrl+K` overlay in-place, and broadcast `SetLocale` / `ReloadTheme` over IPC.
    pub fn set_locale(&self, locale: UiLocale) {
        (self.set_locale_fn)(locale);
    }

    /// Hydrate all 11 pages in-place once background async system probes complete after `<60ms` cold start.
    pub fn apply_hydrated_data(&self, hydrated: StudioInitialData) {
        (self.apply_hydrated_fn)(hydrated);
    }

    /// Recursively count all GTK4 widgets inside the Studio window tree.
    pub fn total_widget_count(&self) -> usize {
        count_widgets_recursive(self.window.upcast_ref::<gtk4::Widget>())
    }
}

pub fn count_widgets_recursive(root: &gtk4::Widget) -> usize {
    let mut total = 1_usize;
    let mut child_opt = root.first_child();
    while let Some(child) = child_opt {
        total += count_widgets_recursive(&child);
        child_opt = child.next_sibling();
    }
    total
}

fn format_window_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "NiriDesk Studio — 系统设置中心",
        "NiriDesk Studio — System Settings",
    )
}

fn format_niri_version_badge(niri_version: Option<&str>, loc: UiLocale) -> String {
    if let Some(raw) = niri_version
        && let Some(first_tok) = raw.split_whitespace().next()
        && !first_tok.is_empty()
    {
        let candidate = format!("Niri {first_tok}");
        if validate_single_language_copy(loc, &candidate).is_ok() {
            return candidate;
        }
    }
    tr(loc, "Niri Wayland", "Niri Wayland").to_string()
}

fn format_ipc_status_line(online: bool, pid: Option<u32>, loc: UiLocale) -> String {
    if online {
        let p = pid.unwrap_or(0);
        if loc.is_zh() {
            format!("桌面守护在线 · PID {p}")
        } else {
            format!("Daemon Online · PID {p}")
        }
    } else {
        tr(loc, "直连系统模式", "Direct System Mode").to_string()
    }
}

/// Build the complete monitor-adaptive (`960×640..1280×840`) 11-page (`Home` + 10 domains)
/// `AdwApplicationWindow`.
pub fn build_studio_window(
    app: Option<&libadwaita::Application>,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    initial_tab: StudioTab,
) -> StudioShell {
    let init_cfg = runtime.theme_state.borrow().clone();
    let init_loc = init_cfg.locale;
    let (init_w, init_h) = compute_adaptive_window_size();

    // Install Studio GTK 4.12+ flattened CssProvider at APPLICATION priority
    let css_provider = gtk4::CssProvider::new();
    css_provider.load_from_string(&generate_studio_css(&init_cfg.resolved));
    if let Some(display) = gdk4::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &css_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 10,
        );
    }

    let window = match app {
        Some(adw_app) => libadwaita::ApplicationWindow::builder()
            .application(adw_app)
            .title(format_window_title(init_loc))
            .default_width(init_w)
            .default_height(init_h)
            .build(),
        None => libadwaita::ApplicationWindow::builder()
            .title(format_window_title(init_loc))
            .default_width(init_w)
            .default_height(init_h)
            .build(),
    };
    window.add_css_class("nd-studio-window");
    window.add_css_class(archetype_css_class(init_cfg.resolved.corner_profile));
    {
        let prov_destroy = css_provider.clone();
        window.connect_destroy(move |_| {
            if let Some(display) = gdk4::Display::default() {
                gtk4::style_context_remove_provider_for_display(&display, &prov_destroy);
            }
        });
    }

    let overlay_host = gtk4::Overlay::new();
    overlay_host.set_hexpand(true);
    overlay_host.set_vexpand(true);

    let toast_overlay = libadwaita::ToastOverlay::new();
    toast_overlay.set_hexpand(true);
    toast_overlay.set_vexpand(true);
    toast_overlay.set_child(Some(&overlay_host));

    let coord = DomainCoordinator::new(toast_overlay.clone(), overlay_host.clone(), initial_tab);
    coord.set_locale(init_loc);
    coord.set_reduced_motion(init_cfg.reduced_motion);
    // Treat pre-hydrated snapshots (e.g. `StudioRuntime::initialize()` in `--self-test` /
    // screenshots) as already hydrated so Home secondary probes run right away without waiting
    // for a second rebuild pass; cold-start `initialize_fast()` sets this inside `apply_hydrated_fn`.
    coord.set_hydrated(initial.health_audit.is_some() || initial.telemetry.is_some());
    let data_state: Rc<RefCell<StudioInitialData>> = Rc::new(RefCell::new(initial.clone()));

    // Top HeaderBar inside AdwToolbarView
    let toolbar_view = libadwaita::ToolbarView::new();
    let header_bar = libadwaita::HeaderBar::new();
    header_bar.add_css_class("nd-studio-headerbar");

    let header_title_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let hdr_brand = gtk4::Label::new(Some("NiriDesk Studio"));
    hdr_brand.add_css_class("nd-overline");
    let hdr_sep = gtk4::Label::new(Some("/"));
    hdr_sep.add_css_class("nd-caption");
    let init_desc = domain_descriptor(initial_tab);
    let hdr_active_domain = gtk4::Label::new(Some(init_desc.title(init_loc)));
    hdr_active_domain.add_css_class("nd-nav-title");
    hdr_active_domain.set_tooltip_text(Some(init_desc.subtitle(init_loc)));
    header_title_box.set_tooltip_text(Some(init_desc.subtitle(init_loc)));
    header_title_box.append(&hdr_brand);
    header_title_box.append(&hdr_sep);
    header_title_box.append(&hdr_active_domain);
    header_bar.set_title_widget(Some(&header_title_box));

    let hdr_back_icon = safe_icon(Some("go-previous-symbolic"), "pan-start-symbolic");
    hdr_back_icon.set_pixel_size(16);
    let hdr_back_btn = gtk4::Button::builder().child(&hdr_back_icon).build();
    hdr_back_btn.add_css_class("nd-nav-back-btn");
    hdr_back_btn.set_sensitive(false);
    let init_back_tip = format_back_button_tooltip(None, init_loc);
    hdr_back_btn.set_tooltip_text(Some(&init_back_tip));
    hdr_back_btn.update_property(&[gtk4::accessible::Property::Label(&init_back_tip)]);
    header_bar.pack_start(&hdr_back_btn);

    let niri_badge = gtk4::Label::new(Some(&format_niri_version_badge(
        initial.niri_version.as_deref(),
        init_loc,
    )));
    niri_badge.add_css_class("nd-badge");
    niri_badge.add_css_class("nd-tabular");
    header_bar.pack_start(&niri_badge);

    let hdr_mode_tip = |mode: niridesk_design::ColorMode, loc: UiLocale| -> &'static str {
        if mode.is_dark() {
            tr(loc, "切换为浅色模式", "Switch to Light mode")
        } else {
            tr(loc, "切换为深色模式", "Switch to Dark mode")
        }
    };
    let hdr_mode_icon_name = |mode: niridesk_design::ColorMode| -> &'static str {
        if mode.is_dark() {
            "weather-clear-symbolic"
        } else {
            "weather-clear-night-symbolic"
        }
    };
    let init_mode = runtime.theme_state.borrow().mode;
    let hdr_quick_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hdr_mode_icon = safe_icon(Some(hdr_mode_icon_name(init_mode)), "weather-clear-symbolic");
    hdr_mode_icon.set_pixel_size(15);
    let hdr_mode_btn = gtk4::Button::builder().child(&hdr_mode_icon).build();
    hdr_mode_btn.add_css_class("nd-header-icon-btn");
    let mode_tip = hdr_mode_tip(init_mode, init_loc);
    hdr_mode_btn.set_tooltip_text(Some(mode_tip));
    hdr_mode_btn.update_property(&[gtk4::accessible::Property::Label(mode_tip)]);
    set_pointer(&hdr_mode_btn);

    let hdr_loc_icon = safe_icon(
        Some("preferences-desktop-locale-symbolic"),
        "preferences-system-symbolic",
    );
    hdr_loc_icon.set_pixel_size(15);
    let hdr_loc_btn = gtk4::Button::builder().child(&hdr_loc_icon).build();
    hdr_loc_btn.add_css_class("nd-header-icon-btn");
    let loc_tip = tr(init_loc, "切换界面语言为英文", "Switch language to Chinese");
    hdr_loc_btn.set_tooltip_text(Some(loc_tip));
    hdr_loc_btn.update_property(&[gtk4::accessible::Property::Label(loc_tip)]);
    set_pointer(&hdr_loc_btn);

    hdr_quick_box.append(&hdr_mode_btn);
    hdr_quick_box.append(&hdr_loc_btn);
    header_bar.pack_end(&hdr_quick_box);

    toolbar_view.add_top_bar(&header_bar);

    // Main Asymmetric Split Body (Fixed `240px` Left Rail + Non-Homogeneous Content Stack)
    let split_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    split_box.set_hexpand(true);
    split_box.set_vexpand(true);

    // --- Left Architectural Navigation Rail (Fixed `240px`, invariant across ZH/EN) ---
    let left_rail = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    left_rail.add_css_class("nd-studio-rail");
    left_rail.set_size_request(LEFT_RAIL_WIDTH, -1);
    left_rail.set_hexpand(false);
    left_rail.set_vexpand(true);

    // Quick Search / Jump Trigger inside Left Rail
    let rail_jump_btn = gtk4::Button::new();
    rail_jump_btn.add_css_class("nd-jump-trigger");
    rail_jump_btn.set_focus_on_click(false);
    set_pointer(&rail_jump_btn);
    let rj_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rj_icon = safe_icon(Some("system-search-symbolic"), "edit-find-symbolic");
    rj_icon.set_pixel_size(14);
    let rj_lbl = gtk4::Label::new(Some(tr(
        init_loc,
        "搜索设置或快捷键…",
        "Search settings...",
    )));
    rj_lbl.set_halign(gtk4::Align::Fill);
    rj_lbl.set_xalign(0.0);
    rj_lbl.set_hexpand(true);
    rj_lbl.set_single_line_mode(true);
    rj_lbl.set_ellipsize(pango::EllipsizeMode::End);
    rj_lbl.set_width_chars(1);
    let rj_kbd = gtk4::Label::new(Some("Ctrl+K"));
    rj_kbd.add_css_class("nd-kbd");
    rj_row.append(&rj_icon);
    rj_row.append(&rj_lbl);
    rj_row.append(&rj_kbd);
    rail_jump_btn.set_child(Some(&rj_row));
    left_rail.append(&rail_jump_btn);

    // Scrollable grouped Navigation List inside Left Rail (`Home` + 3 human sections)
    let nav_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_width(false)
        .propagate_natural_height(false)
        .vexpand(true)
        .build();
    nav_scroll.set_margin_bottom(2);
    let nav_list = gtk4::ListBox::new();
    nav_list.add_css_class("nd-nav-list");
    nav_list.set_selection_mode(gtk4::SelectionMode::Browse);
    nav_list.set_valign(gtk4::Align::Start);
    nav_list.set_margin_bottom(4);
    nav_list.set_adjustment(Some(&nav_scroll.vadjustment()));
    nav_scroll.set_child(Some(&nav_list));
    left_rail.append(&nav_scroll);

    // Compact Single-Line Live Daemon Status Strip (24px)
    let footer_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    footer_line.add_css_class("nd-rail-status-line");
    footer_line.set_valign(gtk4::Align::Center);

    let footer_ipc_dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    footer_ipc_dot.add_css_class("nd-status-dot");
    if initial.daemon_online {
        footer_ipc_dot.add_css_class("ok");
    }
    footer_ipc_dot.set_valign(gtk4::Align::Center);

    let ipc_init_txt = format_ipc_status_line(initial.daemon_online, initial.daemon_pid, init_loc);
    let footer_ipc_val = gtk4::Label::new(Some(&ipc_init_txt));
    footer_ipc_val.add_css_class("nd-caption");
    footer_ipc_val.add_css_class("nd-tabular");
    footer_ipc_val.set_halign(gtk4::Align::Fill);
    footer_ipc_val.set_xalign(0.0);
    footer_ipc_val.set_hexpand(true);
    footer_ipc_val.set_single_line_mode(true);
    footer_ipc_val.set_ellipsize(pango::EllipsizeMode::End);
    footer_ipc_val.set_width_chars(1);
    footer_ipc_val.set_tooltip_text(Some(&ipc_init_txt));

    footer_line.append(&footer_ipc_dot);
    footer_line.append(&footer_ipc_val);
    left_rail.append(&footer_line);

    // --- Right Content Stack (Non-Homogeneous so widest inactive domain NEVER stretches window!) ---
    let stack = gtk4::Stack::builder()
        .transition_type(if init_cfg.reduced_motion {
            gtk4::StackTransitionType::None
        } else {
            gtk4::StackTransitionType::Crossfade
        })
        .transition_duration(120)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();

    split_box.append(&left_rail);
    split_box.append(&stack);
    toolbar_view.set_content(Some(&split_box));
    overlay_host.set_child(Some(&toolbar_view));
    window.set_content(Some(&toast_overlay));

    // Tab navigation synchronizer (row <-> tab resolution strictly via the maps below)
    let suppress_nav_signal = Rc::new(Cell::new(false));
    let row_tab_map: RowTabMap = Rc::new(RefCell::new(HashMap::new()));
    let tab_row_map: TabRowMap = Rc::new(RefCell::new(HashMap::new()));
    let hydrated_once = Rc::new(Cell::new(false));
    let pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>> =
        Rc::new(RefCell::new(None));
    let nav_history = Rc::new(RefCell::new(NavHistory::new(initial_tab)));
    let close_jump_slot: Rc<RefCell<Option<CloseJumpFn>>> = Rc::new(RefCell::new(None));

    // Low-level tab switcher that updates visible stack page + rail selection WITHOUT pushing history
    // (used by internal locale/hydration rebuilds and Back/Forward history replay).
    let activate_tab_only_fn: Rc<dyn Fn(StudioTab)> = {
        let st = stack.clone();
        let nl = nav_list.clone();
        let active_ref = Rc::clone(&coord.active_tab);
        let hdr_lbl = hdr_active_domain.clone();
        let hdr_box = header_title_box.clone();
        let sup = Rc::clone(&suppress_nav_signal);
        let theme_ref = Rc::clone(&runtime.theme_state);
        let rows_ref = Rc::clone(&tab_row_map);

        Rc::new(move |tab: StudioTab| {
            {
                *active_ref.borrow_mut() = tab;
            }
            if st.child_by_name(tab.as_slug()).is_some() {
                st.set_visible_child_name(tab.as_slug());
            }
            let loc = theme_ref.borrow().locale;
            let desc = domain_descriptor(tab);
            hdr_lbl.set_text(desc.title(loc));
            hdr_lbl.set_tooltip_text(Some(desc.subtitle(loc)));
            hdr_box.set_tooltip_text(Some(desc.subtitle(loc)));
            let row_opt = rows_ref.borrow().get(&tab).cloned();
            if let Some(row) = row_opt {
                sup.set(true);
                nl.select_row(Some(&row));
                sup.set(false);
            }
        })
    };

    let sync_back_btn_fn: Rc<dyn Fn()> = {
        let btn = hdr_back_btn.clone();
        let hist_ref = Rc::clone(&nav_history);
        let theme_ref = Rc::clone(&runtime.theme_state);
        Rc::new(move || {
            let loc = theme_ref.borrow().locale;
            let (can_back, prev_tab) = {
                let h = hist_ref.borrow();
                (h.can_go_back(), h.back_target().map(|loc_item| loc_item.tab))
            };
            btn.set_sensitive(can_back);
            if can_back {
                set_pointer(&btn);
            } else {
                btn.set_cursor_from_name(None);
            }
            let tip = format_back_button_tooltip(prev_tab, loc);
            btn.set_tooltip_text(Some(&tip));
            btn.update_property(&[gtk4::accessible::Property::Label(&tip)]);
        })
    };
    sync_back_btn_fn();

    let record_history_fn: RecordHistoryFn = {
        let hist_ref = Rc::clone(&nav_history);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        Rc::new(move |tab: StudioTab, card_id: Option<&str>| {
            hist_ref
                .borrow_mut()
                .push(tab, card_id.map(ToOwned::to_owned));
            sync_btn();
        })
    };

    let switch_tab_fn: Rc<dyn Fn(StudioTab)> = {
        let act = Rc::clone(&activate_tab_only_fn);
        let rec = Rc::clone(&record_history_fn);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        Rc::new(move |tab: StudioTab| {
            *pending_ref.borrow_mut() = None;
            rec(tab, None);
            act(tab);
        })
    };

    let navigate_card_fn: NavigateCardFn = {
        let act = Rc::clone(&activate_tab_only_fn);
        let hist_ref = Rc::clone(&nav_history);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        let coord_nav = coord.clone();
        let hydrated_ref = Rc::clone(&hydrated_once);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        let close_slot = Rc::clone(&close_jump_slot);
        Rc::new(move |tab: StudioTab, card_id: &str, replace_initial: bool| {
            if let Some(ref close_fn) = *close_slot.borrow() {
                close_fn();
            }
            {
                let mut h = hist_ref.borrow_mut();
                if replace_initial {
                    h.replace_current(tab, Some(card_id.to_string()));
                } else {
                    h.push(tab, Some(card_id.to_string()));
                }
            }
            act(tab);
            if !hydrated_ref.get() {
                *pending_ref.borrow_mut() = Some((tab, card_id.to_string()));
            }
            coord_nav.scroll_and_flash_card(card_id);
            sync_btn();
        })
    };

    let replay_history_target = {
        let act = Rc::clone(&activate_tab_only_fn);
        let coord_rep = coord.clone();
        let hydrated_ref = Rc::clone(&hydrated_once);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        let close_slot = Rc::clone(&close_jump_slot);
        Rc::new(move |target: NavLocation| {
            if let Some(ref close_fn) = *close_slot.borrow() {
                close_fn();
            }
            act(target.tab);
            if !hydrated_ref.get() {
                *pending_ref.borrow_mut() =
                    target.card_id.as_ref().map(|c| (target.tab, c.clone()));
            }
            if let Some(ref cid) = target.card_id {
                coord_rep.scroll_and_flash_card(cid);
            }
        })
    };

    let go_back_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        let replay = Rc::clone(&replay_history_target);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        Rc::new(move || {
            let target = {
                let mut h = hist_ref.borrow_mut();
                if h.replaying {
                    None
                } else if let Some(loc_entry) = h.go_back() {
                    h.replaying = true;
                    Some(loc_entry)
                } else {
                    None
                }
            };
            let Some(loc_entry) = target else {
                return false;
            };
            replay(loc_entry);
            hist_ref.borrow_mut().replaying = false;
            sync_btn();
            true
        })
    };

    let go_forward_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        let replay = Rc::clone(&replay_history_target);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        Rc::new(move || {
            let target = {
                let mut h = hist_ref.borrow_mut();
                if h.replaying {
                    None
                } else if let Some(loc_entry) = h.go_forward() {
                    h.replaying = true;
                    Some(loc_entry)
                } else {
                    None
                }
            };
            let Some(loc_entry) = target else {
                return false;
            };
            replay(loc_entry);
            hist_ref.borrow_mut().replaying = false;
            sync_btn();
            true
        })
    };

    let can_go_back_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        Rc::new(move || hist_ref.borrow().can_go_back())
    };
    let can_go_forward_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        Rc::new(move || hist_ref.borrow().can_go_forward())
    };
    let history_len_fn: Rc<dyn Fn() -> usize> = {
        let hist_ref = Rc::clone(&nav_history);
        Rc::new(move || hist_ref.borrow().len())
    };

    {
        let gb = Rc::clone(&go_back_fn);
        hdr_back_btn.connect_clicked(move |_| {
            let _ = gb();
        });
    }

    {
        let nav_hook = Rc::clone(&navigate_card_fn);
        *coord.navigate_card_hook.borrow_mut() = Some(Box::new(move |tab, card_id| {
            nav_hook(tab, card_id, false);
        }));
    }

    {
        let sw = Rc::clone(&switch_tab_fn);
        let sup = Rc::clone(&suppress_nav_signal);
        let map = Rc::clone(&row_tab_map);
        nav_list.connect_row_selected(move |_, row_opt| {
            if sup.get() {
                return;
            }
            let tab_opt = row_opt.and_then(|row| map.borrow().get(&row.index()).copied());
            if let Some(tab) = tab_opt {
                sw(tab);
            }
        });
    }
    {
        // Keyboard activation (Enter/Space) on an already-selected row re-asserts the page;
        // header rows are non-activatable and absent from `map`, so they are ignored twice over.
        let sw = Rc::clone(&switch_tab_fn);
        let sup = Rc::clone(&suppress_nav_signal);
        let map = Rc::clone(&row_tab_map);
        nav_list.connect_row_activated(move |_, row| {
            if sup.get() {
                return;
            }
            let tab_opt = map.borrow().get(&row.index()).copied();
            if let Some(tab) = tab_opt {
                sw(tab);
            }
        });
    }

    // ========================================================================
    // Instant `Ctrl+K` Single-Language Command & Setting Jump Bar Overlay
    // ========================================================================
    let jump_catalog: Rc<RefCell<Vec<JumpItem>>> =
        Rc::new(RefCell::new(build_jump_catalog(&initial.keybinds)));
    let (toggle_jump_fn, refresh_jump_locale_fn, close_jump_fn) = install_ctrl_k_jump_overlay(
        &window,
        &overlay_host,
        &stack,
        &jump_catalog,
        &coord,
        &runtime.theme_state,
        Rc::clone(&activate_tab_only_fn),
        Rc::clone(&switch_tab_fn),
        Rc::clone(&navigate_card_fn),
        Rc::clone(&record_history_fn),
        Rc::clone(&go_back_fn),
        Rc::clone(&go_forward_fn),
        Rc::clone(&hydrated_once),
        Rc::clone(&pending_post_hydrate_card),
    );
    *close_jump_slot.borrow_mut() = Some(Rc::clone(&close_jump_fn));

    // Mouse Back / Forward side buttons (button 8 & button 9) via Capture-phase GestureClick
    {
        let mouse_nav = gtk4::GestureClick::new();
        mouse_nav.set_button(0);
        mouse_nav.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let gb = Rc::clone(&go_back_fn);
        let gf = Rc::clone(&go_forward_fn);
        let close_j = Rc::clone(&close_jump_fn);
        mouse_nav.connect_pressed(move |ctrl, _n_press, _x, _y| match ctrl.current_button() {
            8 => {
                ctrl.set_state(gtk4::EventSequenceState::Claimed);
                close_j();
                let _ = gb();
            }
            9 => {
                ctrl.set_state(gtk4::EventSequenceState::Claimed);
                close_j();
                let _ = gf();
            }
            _ => {}
        });
        window.add_controller(mouse_nav);
    }

    let niri_badge_h = niri_badge.downgrade();
    let footer_ipc_dot_h = footer_ipc_dot.downgrade();
    let footer_ipc_h = footer_ipc_val.downgrade();
    let hdr_mode_m = hdr_mode_btn.clone();
    let hdr_loc_m = hdr_loc_btn.clone();
    {
        let tj = Rc::clone(&toggle_jump_fn);
        rail_jump_btn.connect_clicked(move |_| tj(None));
    }

    // ========================================================================
    // Shared In-Place UI Rebuilder (Powers `<10ms` Live Locale Switch & Async Hydration!)
    // ========================================================================
    // Use weak widget refs inside `rebuild_all_fn` so `hdr_loc_btn -> set_loc -> rebuild_all_fn
    // -> hdr_loc_btn / window` never forms a strong Rc reference cycle across rebuilds or teardown.
    let rebuild_all_fn: Rc<dyn Fn()> = {
        let win_weak = window.downgrade();
        let st_weak = stack.downgrade();
        let nl_weak = nav_list.downgrade();
        let sup = Rc::clone(&suppress_nav_signal);
        let row_tab_r = Rc::clone(&row_tab_map);
        let tab_row_r = Rc::clone(&tab_row_map);
        let coord_r = coord.clone();
        let rt_r = runtime.clone();
        let data_r = Rc::clone(&data_state);
        let prov = css_provider.clone();
        let sw_fn = Rc::clone(&activate_tab_only_fn);
        let sync_back = Rc::clone(&sync_back_btn_fn);
        let jump_cat_r = Rc::clone(&jump_catalog);
        let refresh_jump_loc = Rc::clone(&refresh_jump_locale_fn);

        let hdr_brand_w = hdr_brand.downgrade();
        let niri_badge_w = niri_badge.downgrade();
        let hdr_mode_w = hdr_mode_btn.downgrade();
        let hdr_mode_icon_w = hdr_mode_icon.downgrade();
        let hdr_loc_w = hdr_loc_btn.downgrade();
        let rj_lbl_w = rj_lbl.downgrade();
        let footer_ipc_dot_w = footer_ipc_dot.downgrade();
        let footer_ipc_val_w = footer_ipc_val.downgrade();

        Rc::new(move || {
            let (Some(win), Some(st), Some(nl)) =
                (win_weak.upgrade(), st_weak.upgrade(), nl_weak.upgrade())
            else {
                return;
            };
            let cfg = rt_r.theme_state.borrow().clone();
            let loc = cfg.locale;
            coord_r.set_locale(loc);
            coord_r.set_reduced_motion(cfg.reduced_motion);
            coord_r.dismiss_all_toasts();
            let data = data_r.borrow().clone();
            let preserved_tab = *coord_r.active_tab.borrow();

            // 1. Update shell chrome copy in active single-language `UiLocale`
            win.set_title(Some(format_window_title(loc)));
            if let Some(w) = hdr_brand_w.upgrade() {
                w.set_text("NiriDesk Studio");
            }
            if let Some(w) = niri_badge_w.upgrade() {
                w.set_text(&format_niri_version_badge(
                    data.niri_version.as_deref(),
                    loc,
                ));
            }
            let mode_t = hdr_mode_tip(cfg.mode, loc);
            if let Some(w) = hdr_mode_icon_w.upgrade() {
                w.set_icon_name(Some(hdr_mode_icon_name(cfg.mode)));
            }
            if let Some(w) = hdr_mode_w.upgrade() {
                w.set_tooltip_text(Some(mode_t));
                w.update_property(&[gtk4::accessible::Property::Label(mode_t)]);
            }
            if let Some(w) = hdr_loc_w.upgrade() {
                let loc_t = tr(loc, "切换界面语言为英文", "Switch language to Chinese");
                w.set_tooltip_text(Some(loc_t));
                w.update_property(&[gtk4::accessible::Property::Label(loc_t)]);
            }
            if let Some(w) = rj_lbl_w.upgrade() {
                w.set_text(tr(loc, "搜索设置或快捷键…", "Search settings..."));
            }
            if let Some(dot) = footer_ipc_dot_w.upgrade() {
                if data.daemon_online {
                    dot.add_css_class("ok");
                } else {
                    dot.remove_css_class("ok");
                }
            }
            if let Some(w) = footer_ipc_val_w.upgrade() {
                let line = format_ipc_status_line(data.daemon_online, data.daemon_pid, loc);
                w.set_text(&line);
                w.set_tooltip_text(Some(&line));
            }

            // 2. Rebuild the grouped Left Navigation Rail rows + both lookup maps atomically
            sup.set(true);
            while let Some(child) = nl.first_child() {
                nl.remove(&child);
            }
            {
                let mut row_tabs = row_tab_r.borrow_mut();
                let mut tab_rows = tab_row_r.borrow_mut();
                row_tabs.clear();
                tab_rows.clear();
                for entry in NAV_LAYOUT {
                    let row = gtk4::ListBoxRow::new();
                    match entry {
                        NavEntry::Header(group) => {
                            row.set_selectable(false);
                            row.set_activatable(false);
                            row.set_focusable(false);
                            row.add_css_class("nd-nav-group-row");
                            let hdr = gtk4::Label::new(Some(group.title(loc)));
                            hdr.add_css_class("nd-nav-group-hdr");
                            hdr.set_halign(gtk4::Align::Fill);
                            hdr.set_hexpand(true);
                            hdr.set_xalign(0.0);
                            hdr.set_single_line_mode(true);
                            hdr.set_ellipsize(pango::EllipsizeMode::End);
                            hdr.set_width_chars(1);
                            row.set_child(Some(&hdr));
                            nl.append(&row);
                        }
                        NavEntry::Page(tab) => {
                            let desc = domain_descriptor(tab);
                            row.set_selectable(true);
                            row.set_activatable(true);
                            let row_tip = match loc {
                                UiLocale::ZhCn => format!(
                                    "{} · {}（快捷键 {}）",
                                    desc.title(loc),
                                    desc.subtitle(loc),
                                    tab_shortcut_label(tab)
                                ),
                                UiLocale::EnUs => format!(
                                    "{} — {} ({})",
                                    desc.title(loc),
                                    desc.subtitle(loc),
                                    tab_shortcut_label(tab)
                                ),
                            };
                            row.set_tooltip_text(Some(&row_tip));
                            row.update_property(&[gtk4::accessible::Property::Label(
                                desc.title(loc),
                            )]);
                            set_pointer(&row);

                            let item_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                            item_box.add_css_class("nd-nav-row");
                            item_box.set_halign(gtk4::Align::Fill);
                            item_box.set_hexpand(true);
                            if tab == StudioTab::Home {
                                item_box.add_css_class("nd-nav-row-home");
                            }

                            // Keep `icon_badge` strictly fixed-width (`hexpand = false`, `Align::Start`)
                            // with inner CSS padding (`5px` around `14px` icon = `24×24px`); never set
                            // `hexpand(true)` on its child icon, which in GTK4 propagates upward and
                            // shifts badges horizontally relative to each row's label length.
                            let icon_badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                            icon_badge.add_css_class("nd-nav-badge");
                            icon_badge.add_css_class(nav_badge_tone_class(tab));
                            icon_badge.set_halign(gtk4::Align::Start);
                            icon_badge.set_valign(gtk4::Align::Center);
                            icon_badge.set_hexpand(false);
                            icon_badge.set_vexpand(false);

                            let icon =
                                safe_icon(Some(desc.icon_name), "applications-system-symbolic");
                            icon.set_pixel_size(14);
                            icon.add_css_class("nd-nav-icon");
                            icon.set_halign(gtk4::Align::Center);
                            icon.set_valign(gtk4::Align::Center);
                            icon.set_hexpand(false);
                            icon.set_vexpand(false);
                            icon_badge.append(&icon);

                            // Lock `width_chars = 1` + `Align::Fill` + `xalign(0.0)` + `hexpand` +
                            // `ellipsize` inside `nav_scroll(propagate_natural_width = false)` so
                            // rail stays identically `240px` across ZhCn/EnUs without collapsing.
                            let title = gtk4::Label::new(Some(desc.title(loc)));
                            title.add_css_class("nd-nav-title");
                            title.set_halign(gtk4::Align::Fill);
                            title.set_xalign(0.0);
                            title.set_hexpand(true);
                            title.set_valign(gtk4::Align::Center);
                            title.set_single_line_mode(true);
                            title.set_ellipsize(pango::EllipsizeMode::End);
                            title.set_width_chars(1);

                            item_box.append(&icon_badge);
                            item_box.append(&title);
                            row.set_child(Some(&item_box));
                            nl.append(&row);
                            row_tabs.insert(row.index(), tab);
                            tab_rows.insert(tab, row);
                        }
                    }
                }
            }
            sup.set(false);

            // 3. Clear coordinator hooks & rebuild all 11 pages cleanly inside `stack`
            let prev_transition = st.transition_type();
            st.set_transition_type(gtk4::StackTransitionType::None);
            coord_r.clear_for_rebuild();
            while let Some(child) = st.first_child() {
                st.remove(&child);
            }

            for tab in StudioTab::ALL {
                coord_r.set_building_tab(Some(tab));
                let page: gtk4::Widget = match tab {
                    StudioTab::Home => {
                        build_home_dashboard_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::Appearance => {
                        build_appearance_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::Wallpapers => {
                        build_wallpapers_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::DisplayInput => {
                        build_display_input_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::AudioCapture => {
                        build_audio_capture_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::NetworkRemote => {
                        build_network_remote_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::PerformanceGaming => {
                        build_performance_gaming_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::StorageServices => {
                        build_storage_services_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::PackagesSecurity => {
                        build_packages_security_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::NotificationsKeybinds => {
                        build_notifications_keybinds_domain(&rt_r, &data, &coord_r).upcast()
                    }
                    StudioTab::ConfigsAudit => {
                        build_configs_audit_domain(&rt_r, &data, &coord_r).upcast()
                    }
                };
                coord_r.set_building_tab(None);
                st.add_named(&page, Some(tab.as_slug()));
            }

            // 4. Re-register shell theme listener on coordinator
            {
                let prov_c = prov.clone();
                let win_weak = win.downgrade();
                let stack_weak = st.downgrade();
                let mode_btn_weak = hdr_mode_w.clone();
                let mode_icon_weak = hdr_mode_icon_w.clone();

                let coord_theme = coord_r.clone();
                coord_r.on_theme_changed(move |new_cfg| {
                    coord_theme.set_reduced_motion(new_cfg.reduced_motion);
                    prov_c.load_from_string(&generate_studio_css(&new_cfg.resolved));
                    if let Some(mb) = mode_btn_weak.upgrade() {
                        let tip = hdr_mode_tip(new_cfg.mode, new_cfg.locale);
                        if let Some(mi) = mode_icon_weak.upgrade() {
                            mi.set_icon_name(Some(hdr_mode_icon_name(new_cfg.mode)));
                        }
                        mb.set_tooltip_text(Some(tip));
                        mb.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    }

                    if let Some(w) = win_weak.upgrade() {
                        for p in [
                            CornerProfile::ArchitecturalCrisp,
                            CornerProfile::SoftTactile,
                            CornerProfile::TechnicalChamfer,
                        ] {
                            w.remove_css_class(archetype_css_class(p));
                        }
                        w.add_css_class(archetype_css_class(new_cfg.resolved.corner_profile));
                    }
                    if let Some(s) = stack_weak.upgrade() {
                        s.set_transition_type(if new_cfg.reduced_motion {
                            gtk4::StackTransitionType::None
                        } else {
                            gtk4::StackTransitionType::Crossfade
                        });
                    }
                });
            }

            // 5. Refresh `Ctrl+K` Jump Catalog & localized overlay labels
            *jump_cat_r.borrow_mut() = build_jump_catalog(&data.keybinds);
            refresh_jump_loc(loc);

            // 6. Synchronize GTK4 stock internal widget chrome (SearchEntry / DropDown tooltips & labels)
            localize_gtk_stock_chrome(win.upcast_ref::<gtk4::Widget>(), loc);

            // 7. Restore active tab, Back button tooltip, and transition setting without pushing history
            sw_fn(preserved_tab);
            sync_back();
            st.set_transition_type(if cfg.reduced_motion {
                gtk4::StackTransitionType::None
            } else {
                prev_transition
            });
            prov.load_from_string(&generate_studio_css(&cfg.resolved));
        })
    };

    // Populate initial 11 pages & grouped rail immediately
    rebuild_all_fn();
    gtk4::prelude::GtkWindowExt::set_focus(&window, gtk4::Widget::NONE);

    // Direct synchronous `set_locale_fn` (for external callers, self-test, and screenshot runner)
    let set_locale_fn: Rc<dyn Fn(UiLocale)> = {
        let rt_loc = runtime.clone();
        let rb_loc = Rc::clone(&rebuild_all_fn);
        Rc::new(move |new_locale: UiLocale| {
            let changed = {
                let mut cfg = rt_loc.theme_state.borrow_mut();
                if cfg.locale == new_locale {
                    false
                } else {
                    cfg.locale = new_locale;
                    cfg.recompute();
                    true
                }
            };
            if changed {
                let snap = rt_loc.theme_state.borrow().clone();
                rt_loc.persist_and_broadcast_locale(&snap);
            }
            rb_loc();
        })
    };

    // Wire `coord.locale_switch_hook` (invoked from Domain 1 `Appearance` language buttons;
    // deferred via `idle_add_local_once` so child button signal emission unwinds cleanly first!)
    {
        let set_loc = Rc::clone(&set_locale_fn);
        *coord.locale_switch_hook.borrow_mut() = Some(Box::new(move |target_locale: UiLocale| {
            let sl = Rc::clone(&set_loc);
            glib::idle_add_local_once(move || {
                sl(target_locale);
            });
        }));
    }

    // Wire Header Dark/Light & Locale quick toggles
    {
        let rt_mode = runtime.clone();
        let coord_mode = coord.clone();
        hdr_mode_m.connect_clicked(move |_| {
            let snap = {
                let mut cfg = rt_mode.theme_state.borrow_mut();
                cfg.mode = match cfg.mode {
                    niridesk_design::ColorMode::Dark => niridesk_design::ColorMode::Light,
                    niridesk_design::ColorMode::Light => niridesk_design::ColorMode::Dark,
                };
                cfg.recompute();
                cfg.clone()
            };
            coord_mode.notify_theme_changed(&snap);
            rt_mode.persist_and_broadcast_theme(&snap);
        });
    }
    {
        let rt_loc = runtime.clone();
        let set_loc = Rc::clone(&set_locale_fn);
        hdr_loc_m.connect_clicked(move |_| {
            let next_loc = match rt_loc.theme_state.borrow().locale {
                UiLocale::ZhCn => UiLocale::EnUs,
                UiLocale::EnUs => UiLocale::ZhCn,
            };
            let sl = Rc::clone(&set_loc);
            glib::idle_add_local_once(move || {
                sl(next_loc);
            });
        });
    }

    // Hydrated async system data applier (invoked after `<60ms` fast window presentation)
    let apply_hydrated_fn: Rc<dyn Fn(StudioInitialData)> = {
        let rt_h = runtime.clone();
        let data_h = Rc::clone(&data_state);
        let rb_h = Rc::clone(&rebuild_all_fn);
        let coord_h = coord.clone();
        let win_h = window.downgrade();
        let stack_h = stack.downgrade();
        let jump_cat_h = Rc::clone(&jump_catalog);
        let sw_h = Rc::clone(&activate_tab_only_fn);
        let sync_back_h = Rc::clone(&sync_back_btn_fn);
        let hydrated_h = Rc::clone(&hydrated_once);
        let pending_card_h = Rc::clone(&pending_post_hydrate_card);

        Rc::new(move |hydrated: StudioInitialData| {
            hydrated_h.set(true);
            coord_h.set_hydrated(true);
            let pending_jump = pending_card_h.borrow_mut().take();
            if let Some(scale) = crate::runtime::primary_niri_output(
                &hydrated.niri_outputs,
                hydrated.primary_output_name.as_deref(),
            )
            .and_then(|o| o.logical.as_ref().map(|l| l.scale))
            .filter(|s| s.is_finite() && (0.5..=4.0).contains(s))
            {
                rt_h.theme_state.borrow_mut().output_scale = scale;
            }
            let (Some(win_now), Some(stack_now)) = (win_h.upgrade(), stack_h.upgrade()) else {
                return;
            };
            let active_tab = *coord_h.active_tab.borrow();
            let focus_is_editing = gtk4::prelude::GtkWindowExt::focus(&win_now).is_some_and(|w| {
                w.is::<gtk4::TextView>()
                    || w.is::<gtk4::Entry>()
                    || w.is::<gtk4::SearchEntry>()
                    || w.is::<gtk4::PasswordEntry>()
                    || w.is::<gtk4::Text>()
            });
            let preserve_active = coord_h.editor_dirty.get()
                || coord_h.active_revert_dialog.get()
                || focus_is_editing;

            *jump_cat_h.borrow_mut() = build_jump_catalog(&hydrated.keybinds);
            *data_h.borrow_mut() = hydrated;

            if !preserve_active {
                rb_h();
                if let Some((jtab, jcard)) = pending_jump
                    && *coord_h.active_tab.borrow() == jtab
                {
                    coord_h.scroll_and_flash_card(&jcard);
                }
                return;
            }

            // Preserve the user's active tab/input/dialog while hydrating all other domains cleanly.
            // If Home stayed mounted (e.g. Ctrl+K open during cold start), fire its deferred
            // secondary probes in place without tearing down focused widgets.
            coord_h.fire_hydrated_callbacks();
            let data_snap = data_h.borrow().clone();
            let loc = rt_h.theme_state.borrow().locale;
            if let Some(nb) = niri_badge_h.upgrade() {
                nb.set_text(&format_niri_version_badge(
                    data_snap.niri_version.as_deref(),
                    loc,
                ));
            }
            if let Some(dot) = footer_ipc_dot_h.upgrade() {
                if data_snap.daemon_online {
                    dot.add_css_class("ok");
                } else {
                    dot.remove_css_class("ok");
                }
            }
            if let Some(fi) = footer_ipc_h.upgrade() {
                let line = format_ipc_status_line(data_snap.daemon_online, data_snap.daemon_pid, loc);
                fi.set_text(&line);
                fi.set_tooltip_text(Some(&line));
            }
            let prev_transition = stack_now.transition_type();
            stack_now.set_transition_type(gtk4::StackTransitionType::None);
            for tab in StudioTab::ALL {
                if tab == active_tab
                    || (tab == StudioTab::ConfigsAudit && coord_h.editor_dirty.get())
                {
                    continue;
                }
                // Prune detached tab's card anchors, sub-tab routes, and theme listeners first
                // so orphaned widgets (e.g. QuickTile badges) never leak in memory.
                coord_h.prune_tab(tab);
                if let Some(old_child) = stack_now.child_by_name(tab.as_slug()) {
                    stack_now.remove(&old_child);
                }
                coord_h.set_building_tab(Some(tab));
                let new_child: gtk4::Widget = match tab {
                    StudioTab::Home => {
                        build_home_dashboard_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::Appearance => {
                        build_appearance_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::Wallpapers => {
                        build_wallpapers_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::DisplayInput => {
                        build_display_input_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::AudioCapture => {
                        build_audio_capture_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::NetworkRemote => {
                        build_network_remote_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::PerformanceGaming => {
                        build_performance_gaming_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::StorageServices => {
                        build_storage_services_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::PackagesSecurity => {
                        build_packages_security_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::NotificationsKeybinds => {
                        build_notifications_keybinds_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                    StudioTab::ConfigsAudit => {
                        build_configs_audit_domain(&rt_h, &data_snap, &coord_h).upcast()
                    }
                };
                coord_h.set_building_tab(None);
                stack_now.add_named(&new_child, Some(tab.as_slug()));
            }
            localize_gtk_stock_chrome(win_now.upcast_ref::<gtk4::Widget>(), loc);
            sw_h(active_tab);
            sync_back_h();
            stack_now.set_transition_type(prev_transition);
            if let Some((jtab, jcard)) = pending_jump
                && *coord_h.active_tab.borrow() == jtab
            {
                coord_h.scroll_and_flash_card(&jcard);
            }
        })
    };

    // Periodic lightweight daemon connection heartbeat when running interactively
    if !runtime.read_only_mode {
        let sock = runtime.socket_path.clone();
        let rt_hb = runtime.clone();
        let ipc_dot_weak = footer_ipc_dot.downgrade();
        let ipc_lbl_weak = footer_ipc_val.downgrade();
        let win_weak = window.downgrade();

        glib::timeout_add_seconds_local(4, move || {
            let Some(win) = win_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !win.is_mapped() {
                return glib::ControlFlow::Continue;
            }
            let s_path = sock.clone();
            let dot_weak = ipc_dot_weak.clone();
            let lbl_weak = ipc_lbl_weak.clone();
            let win_done = win_weak.clone();
            let loc_now = rt_hb.theme_state.borrow().locale;
            rt_hb.spawn_on_main(
                async move {
                    tokio::time::timeout(
                        Duration::from_millis(200),
                        IpcClient::send_oneshot(&s_path, DaemonRequest::Ping),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                },
                move |resp_opt| {
                    let (Some(win_now), Some(lbl_done)) =
                        (win_done.upgrade(), lbl_weak.upgrade())
                    else {
                        return;
                    };
                    if !win_now.is_mapped() {
                        return;
                    }
                    match resp_opt {
                        Some(DaemonResponse::Pong { pid, .. }) => {
                            let line = format_ipc_status_line(true, Some(pid), loc_now);
                            lbl_done.set_text(&line);
                            lbl_done.set_tooltip_text(Some(&line));
                            if let Some(d) = dot_weak.upgrade() {
                                d.add_css_class("ok");
                            }
                        }
                        _ => {
                            let line = format_ipc_status_line(false, None, loc_now);
                            lbl_done.set_text(&line);
                            lbl_done.set_tooltip_text(Some(&line));
                            if let Some(d) = dot_weak.upgrade() {
                                d.remove_css_class("ok");
                            }
                        }
                    }
                },
            );
            glib::ControlFlow::Continue
        });
    }

    {
        let coord_d = coord.clone();
        let close_d = Rc::clone(&close_jump_slot);
        window.connect_destroy(move |_| {
            coord_d.clear_for_rebuild();
            *coord_d.locale_switch_hook.borrow_mut() = None;
            *coord_d.navigate_card_hook.borrow_mut() = None;
            *close_d.borrow_mut() = None;
        });
    }

    StudioShell {
        window,
        stack,
        nav_list,
        coord,
        css_provider,
        switch_tab_fn,
        navigate_card_fn,
        go_back_fn,
        go_forward_fn,
        can_go_back_fn,
        can_go_forward_fn,
        history_len_fn,
        toggle_jump_fn,
        set_locale_fn,
        apply_hydrated_fn,
    }
}

pub(crate) fn tab_for_digit_shortcut(keyval: gdk4::Key) -> Option<StudioTab> {
    match keyval {
        gdk4::Key::_1 | gdk4::Key::KP_1 => Some(StudioTab::Appearance),
        gdk4::Key::_2 | gdk4::Key::KP_2 => Some(StudioTab::Wallpapers),
        gdk4::Key::_3 | gdk4::Key::KP_3 => Some(StudioTab::DisplayInput),
        gdk4::Key::_4 | gdk4::Key::KP_4 => Some(StudioTab::AudioCapture),
        gdk4::Key::_5 | gdk4::Key::KP_5 => Some(StudioTab::NetworkRemote),
        gdk4::Key::_6 | gdk4::Key::KP_6 => Some(StudioTab::PerformanceGaming),
        gdk4::Key::_7 | gdk4::Key::KP_7 => Some(StudioTab::StorageServices),
        gdk4::Key::_8 | gdk4::Key::KP_8 => Some(StudioTab::PackagesSecurity),
        gdk4::Key::_9 | gdk4::Key::KP_9 => Some(StudioTab::NotificationsKeybinds),
        gdk4::Key::_0 | gdk4::Key::KP_0 => Some(StudioTab::ConfigsAudit),
        _ => None,
    }
}

fn find_visible_search_entry(root: &gtk4::Widget) -> Option<gtk4::SearchEntry> {
    if !root.is_visible() {
        return None;
    }
    if let Some(se) = root.downcast_ref::<gtk4::SearchEntry>()
        && se.is_sensitive()
    {
        return Some(se.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_visible_search_entry(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn install_ctrl_k_jump_overlay(
    window: &libadwaita::ApplicationWindow,
    overlay_host: &gtk4::Overlay,
    stack: &gtk4::Stack,
    catalog: &Rc<RefCell<Vec<JumpItem>>>,
    coord: &DomainCoordinator,
    theme_state: &Rc<RefCell<crate::runtime::ActiveThemeConfig>>,
    activate_tab_fn: Rc<dyn Fn(StudioTab)>,
    switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    navigate_card_fn: NavigateCardFn,
    record_history_fn: RecordHistoryFn,
    go_back_fn: Rc<dyn Fn() -> bool>,
    go_forward_fn: Rc<dyn Fn() -> bool>,
    hydrated_once: Rc<Cell<bool>>,
    pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>>,
) -> (ToggleJumpFn, RefreshJumpLocaleFn, CloseJumpFn) {
    let init_loc = theme_state.borrow().locale;

    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nd-jump-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    scrim.set_visible(false);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    dialog.add_css_class("nd-jump-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Start);
    dialog.set_size_request(620, -1);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::new(Some(tr(
        init_loc,
        "全局设置与快捷键跳转",
        "Command & Setting Quick Jump",
    )));
    title_lbl.add_css_class("nd-overline");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    let esc_hint = gtk4::Label::new(Some(tr(
        init_loc,
        "上下键选择 · Enter 跳转 · Esc 关闭",
        "Up/Down Select · Enter Jump · Esc Close",
    )));
    esc_hint.add_css_class("nd-caption");
    header_row.append(&title_lbl);
    header_row.append(&esc_hint);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            init_loc,
            "输入关键词搜索设置、主题预设或快捷键（如：VRR、护眼、显存、PipeWire）",
            "Search settings, theme presets, or shortcuts (e.g. VRR, audio, wallpaper, audit)",
        ))
        .hexpand(true)
        .build();
    search_entry.add_css_class("nd-omniray-entry");

    let results_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(280)
        .max_content_height(340)
        .hexpand(true)
        .build();

    let results_list = gtk4::ListBox::new();
    results_list.add_css_class("nd-jump-list");
    results_list.set_selection_mode(gtk4::SelectionMode::Single);
    results_scroll.set_child(Some(&results_list));

    dialog.append(&header_row);
    dialog.append(&search_entry);
    dialog.append(&results_scroll);

    let dialog_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::Crossfade)
        .transition_duration(if theme_state.borrow().reduced_motion {
            0
        } else {
            110
        })
        .reveal_child(false)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Start)
        .child(&dialog)
        .build();
    scrim.append(&dialog_revealer);
    overlay_host.add_overlay(&scrim);

    let prev_focus: Rc<RefCell<Option<gtk4::Widget>>> = Rc::new(RefCell::new(None));
    let close_jump: Rc<dyn Fn()> = {
        let scrim_c = scrim.downgrade();
        let rev_c = dialog_revealer.downgrade();
        let prev_c = Rc::clone(&prev_focus);
        Rc::new(move || {
            let (Some(scrim_w), Some(rev_w)) = (scrim_c.upgrade(), rev_c.upgrade()) else {
                return;
            };
            if !scrim_w.is_visible() {
                return;
            }
            rev_w.set_reveal_child(false);
            scrim_w.set_visible(false);
            if let Some(w) = prev_c.borrow_mut().take()
                && w.is_mapped()
                && w.is_sensitive()
            {
                let _ = w.grab_focus();
            }
        })
    };

    // Dismiss Jump Bar when clicking the translucent scrim outside `dialog`.
    {
        let click = gtk4::GestureClick::new();
        let scrim_click = scrim.clone();
        let dialog_bounds = dialog.clone();
        let close_c = Rc::clone(&close_jump);
        click.connect_released(move |_, _, x, y| {
            let inside = dialog_bounds
                .compute_bounds(&scrim_click)
                .is_some_and(|b| b.contains_point(&gtk4::graphene::Point::new(x as f32, y as f32)));
            if !inside {
                close_c();
            }
        });
        scrim.add_controller(click);
    }

    let current_hits: Rc<RefCell<Vec<ScoredJumpItem>>> = Rc::new(RefCell::new(Vec::new()));

    let execute_hit: Rc<dyn Fn(usize)> = {
        let hits_ref = Rc::clone(&current_hits);
        let scrim_c = scrim.downgrade();
        let rev_c = dialog_revealer.downgrade();
        let prev_c = Rc::clone(&prev_focus);
        let act_c = Rc::clone(&activate_tab_fn);
        let nav_c = Rc::clone(&navigate_card_fn);
        let rec_c = Rc::clone(&record_history_fn);
        let coord_c = coord.clone();
        let hydrated_c = Rc::clone(&hydrated_once);
        let pending_c = Rc::clone(&pending_post_hydrate_card);

        Rc::new(move |idx: usize| {
            let action_opt = hits_ref.borrow().get(idx).map(|s| s.item.action.clone());
            let Some(action) = action_opt else {
                return;
            };
            // Reset Revealer state alongside scrim visibility so subsequent Ctrl+K opens
            // replay the crossfade transition cleanly instead of popping in abruptly.
            if let Some(rev) = rev_c.upgrade() {
                rev.set_reveal_child(false);
            }
            if let Some(scrim_w) = scrim_c.upgrade() {
                scrim_w.set_visible(false);
            }
            *prev_c.borrow_mut() = None;

            match action {
                JumpAction::NavigateCard { tab, card_id } => {
                    nav_c(tab, card_id, false);
                }
                JumpAction::ApplyThemePreset { preset_id } => {
                    rec_c(StudioTab::Appearance, Some("appearance-presets"));
                    act_c(StudioTab::Appearance);
                    if !hydrated_c.get() {
                        *pending_c.borrow_mut() =
                            Some((StudioTab::Appearance, "appearance-presets".to_string()));
                    }
                    if let Some(ref hook) = *coord_c.apply_preset_hook.borrow() {
                        hook(preset_id);
                    }
                    coord_c.scroll_and_flash_card("appearance-presets");
                }
                JumpAction::InspectKeybind { chord } => {
                    rec_c(StudioTab::NotificationsKeybinds, Some("keybinds-table"));
                    act_c(StudioTab::NotificationsKeybinds);
                    if !hydrated_c.get() {
                        *pending_c.borrow_mut() = Some((
                            StudioTab::NotificationsKeybinds,
                            "keybinds-table".to_string(),
                        ));
                    }
                    if let Some(ref hook) = *coord_c.inspect_keybind_hook.borrow() {
                        hook(&chord);
                    } else {
                        coord_c.scroll_and_flash_card("keybinds-table");
                    }
                }
            }
        })
    };

    let repopulate_jump_list: Rc<dyn Fn(&str)> = {
        let cat = Rc::clone(catalog);
        let list_w = results_list.clone();
        let hits_ref = Rc::clone(&current_hits);
        let theme_ref = Rc::clone(theme_state);

        Rc::new(move |query: &str| {
            let loc = theme_ref.borrow().locale;
            while let Some(c) = list_w.first_child() {
                list_w.remove(&c);
            }
            let ranked = search_jump_catalog(&cat.borrow(), query, 14);
            if ranked.is_empty() {
                let empty_row = gtk4::ListBoxRow::new();
                empty_row.set_selectable(false);
                empty_row.set_activatable(false);
                empty_row.set_focusable(false);
                let empty_box = crate::domains::build_empty_state(
                    "system-search-symbolic",
                    tr(loc, "未找到匹配的设置或快捷键", "No Matching Settings Found"),
                    tr(
                        loc,
                        "请尝试输入更短的关键词，例如：侧栏、悬浮岛、护眼、PipeWire 或快捷键名称。",
                        "Try a shorter keyword such as rail, islands, audio, VRR, or a shortcut name.",
                    ),
                );
                empty_row.set_child(Some(&empty_box));
                list_w.append(&empty_row);
                *hits_ref.borrow_mut() = ranked;
                return;
            }
            for scored in &ranked {
                let row = gtk4::ListBoxRow::new();
                set_pointer(&row);
                let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let top_lbl = gtk4::Label::new(Some(scored.item.title(loc)));
                top_lbl.add_css_class("nd-nav-title");
                top_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&top_lbl, 52);

                let sub_lbl = gtk4::Label::new(Some(scored.item.subtitle(loc)));
                sub_lbl.add_css_class("nd-caption");
                sub_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&sub_lbl, 64);

                text_col.append(&top_lbl);
                text_col.append(&sub_lbl);

                let badge = gtk4::Label::new(Some(scored.item.badge(loc)));
                badge.add_css_class("nd-badge");
                badge.add_css_class("nd-badge-accent");
                badge.set_valign(gtk4::Align::Center);

                hbox.append(&text_col);
                hbox.append(&badge);
                row.set_child(Some(&hbox));
                list_w.append(&row);
            }

            if let Some(first) = list_w.row_at_index(0) {
                list_w.select_row(Some(&first));
            }
            *hits_ref.borrow_mut() = ranked;
        })
    };

    {
        let repop = Rc::clone(&repopulate_jump_list);
        search_entry.connect_search_changed(move |entry| {
            repop(&entry.text());
        });
    }
    {
        let exec = Rc::clone(&execute_hit);
        results_list.connect_row_activated(move |_, row| {
            if let Ok(idx) = usize::try_from(row.index()) {
                exec(idx);
            }
        });
    }
    {
        let exec = Rc::clone(&execute_hit);
        let list_w = results_list.clone();
        search_entry.connect_activate(move |_| {
            let idx = list_w
                .selected_row()
                .and_then(|r| usize::try_from(r.index()).ok())
                .unwrap_or(0);
            exec(idx);
        });
    }

    // Up / Down / Escape key navigation inside search entry
    {
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let list_w = results_list;
        let scroll_w = results_scroll;
        let close_esc = Rc::clone(&close_jump);
        let hits_ref = Rc::clone(&current_hits);

        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gdk4::Key::Escape {
                close_esc();
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Down || keyval == gdk4::Key::Up {
                let len = hits_ref.borrow().len() as i32;
                if len > 0 {
                    let cur = list_w.selected_row().map_or(0, |r| r.index());
                    let next = if keyval == gdk4::Key::Down {
                        (cur + 1).rem_euclid(len)
                    } else {
                        (cur - 1).rem_euclid(len)
                    };
                    if let Some(r) = list_w.row_at_index(next) {
                        list_w.select_row(Some(&r));
                        if let Some(bounds) = r.compute_bounds(&list_w) {
                            let vadj = scroll_w.vadjustment();
                            let top = f64::from(bounds.y());
                            let bottom = top + f64::from(bounds.height());
                            let view_top = vadj.value();
                            let view_bottom = view_top + vadj.page_size();
                            if top < view_top {
                                vadj.set_value(top.max(0.0));
                            } else if bottom > view_bottom && vadj.page_size() > 0.0 {
                                vadj.set_value((bottom - vadj.page_size()).max(0.0));
                            }
                        }
                    }
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        search_entry.add_controller(key_ctrl);
    }

    let refresh_locale_fn: Rc<dyn Fn(UiLocale)> = {
        let t_w = title_lbl;
        let e_w = esc_hint;
        let s_w = search_entry.clone();
        let repop = Rc::clone(&repopulate_jump_list);

        Rc::new(move |loc: UiLocale| {
            t_w.set_text(tr(
                loc,
                "全局设置与快捷键跳转",
                "Command & Setting Quick Jump",
            ));
            e_w.set_text(tr(
                loc,
                "上下键选择 · Enter 跳转 · Esc 关闭",
                "Up/Down Select · Enter Jump · Esc Close",
            ));
            s_w.set_placeholder_text(Some(tr(
                loc,
                "输入关键词搜索设置、主题预设或快捷键（如：VRR、护眼、显存、PipeWire）",
                "Search settings, theme presets, or shortcuts (e.g. VRR, audio, wallpaper, audit)",
            )));
            repop(&s_w.text());
        })
    };

    let toggle_fn: ToggleJumpFn = {
        let win_f = window.downgrade();
        let scrim_t = scrim.downgrade();
        let rev_t = dialog_revealer.downgrade();
        let theme_t = Rc::clone(theme_state);
        let entry_t = search_entry.downgrade();
        let repop = Rc::clone(&repopulate_jump_list);
        let prev_f = Rc::clone(&prev_focus);
        let close_t = Rc::clone(&close_jump);

        Rc::new(move |seed_query: Option<&str>| {
            let (Some(win_now), Some(scrim_now), Some(rev_now), Some(entry_now)) = (
                win_f.upgrade(),
                scrim_t.upgrade(),
                rev_t.upgrade(),
                entry_t.upgrade(),
            ) else {
                return;
            };
            let dur = if theme_t.borrow().reduced_motion { 0 } else { 110 };
            rev_now.set_transition_duration(dur);
            if let Some(q) = seed_query {
                if !scrim_now.is_visible() {
                    *prev_f.borrow_mut() = gtk4::prelude::GtkWindowExt::focus(&win_now);
                }
                scrim_now.set_visible(true);
                rev_now.set_reveal_child(true);
                entry_now.set_text(q);
                repop(q);
                let _ = entry_now.grab_focus();
                return;
            }
            let next_vis = !scrim_now.is_visible();
            if next_vis {
                *prev_f.borrow_mut() = gtk4::prelude::GtkWindowExt::focus(&win_now);
                scrim_now.set_visible(true);
                rev_now.set_reveal_child(true);
                entry_now.set_text("");
                repop("");
                let _ = entry_now.grab_focus();
            } else {
                close_t();
            }
        })
    };

    // Global window shortcut controller (`Ctrl+K`, `Ctrl+F`, `Ctrl+1..0`, `Alt+1..0`, `Alt+Left/Right`, `Alt+Home`, `Escape`)
    {
        let win_keys = gtk4::EventControllerKey::new();
        win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let tj = Rc::clone(&toggle_fn);
        let sw = switch_tab_fn;
        let gb = go_back_fn;
        let gf = go_forward_fn;
        let scrim_w = scrim.downgrade();
        let close_w = Rc::clone(&close_jump);
        let stack_w = stack.downgrade();

        win_keys.connect_key_pressed(move |_, keyval, _, state| {
            let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
            let alt = state.contains(gdk4::ModifierType::ALT_MASK);
            let super_mod = state.contains(gdk4::ModifierType::SUPER_MASK);
            let scrim_vis = scrim_w.upgrade().is_some_and(|s| s.is_visible());

            if ctrl && !alt && (keyval == gdk4::Key::k || keyval == gdk4::Key::K) {
                tj(None);
                return glib::Propagation::Stop;
            }
            if ctrl && !alt && (keyval == gdk4::Key::f || keyval == gdk4::Key::F) {
                if !scrim_vis
                    && let Some(st) = stack_w.upgrade()
                    && let Some(vis_page) = st.visible_child()
                    && let Some(se) = find_visible_search_entry(&vis_page)
                {
                    let _ = se.grab_focus();
                    return glib::Propagation::Stop;
                }
                tj(None);
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Escape && scrim_vis {
                close_w();
                return glib::Propagation::Stop;
            }
            if ((ctrl && !alt) || (alt && !ctrl))
                && !super_mod
                && !scrim_vis
                && let Some(t) = tab_for_digit_shortcut(keyval)
            {
                sw(t);
                return glib::Propagation::Stop;
            }
            if alt && !ctrl && !super_mod && !scrim_vis {
                if keyval == gdk4::Key::Left || keyval == gdk4::Key::KP_Left {
                    let _ = gb();
                    return glib::Propagation::Stop;
                }
                if keyval == gdk4::Key::Right || keyval == gdk4::Key::KP_Right {
                    let _ = gf();
                    return glib::Propagation::Stop;
                }
            }
            // `Alt+Home` -> Overview. Deliberately NOT `Ctrl+Home`, which text editors (config
            // editor `TextView`) need for "jump to document start".
            if alt
                && !ctrl
                && !super_mod
                && !scrim_vis
                && (keyval == gdk4::Key::Home || keyval == gdk4::Key::KP_Home)
            {
                sw(StudioTab::Home);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(win_keys);
    }

    (toggle_fn, refresh_locale_fn, close_jump)
}

/// Capture `window` to a pixel-exact PNG via `gtk4::WidgetPaintable` + GSK `render_texture` + `gdk4::Texture::save_to_png`.
/// Returns `Ok(None)` when GTK4 has queued a resize and the next frame paint has not completed yet.
pub fn try_capture_window_to_png(
    window: &libadwaita::ApplicationWindow,
    paintable: &gtk4::WidgetPaintable,
    output_path: &Path,
) -> Result<Option<(i32, i32)>, String> {
    let width = window.width().max(STUDIO_WINDOW_WIDTH);
    let height = window.height().max(STUDIO_WINDOW_HEIGHT);

    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));

    let Some(node) = snapshot.to_node() else {
        window.queue_draw();
        return Ok(None);
    };

    let viewport = gtk4::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);

    let texture = if let Some(native_renderer) = window.renderer() {
        native_renderer.render_texture(&node, Some(&viewport))
    } else {
        let cairo_renderer = gtk4::gsk::CairoRenderer::new();
        cairo_renderer
            .realize(gdk4::Surface::NONE)
            .map_err(|e| format!("CairoRenderer realize failed: {e}"))?;
        let tex = cairo_renderer.render_texture(&node, Some(&viewport));
        cairo_renderer.unrealize();
        tex
    };

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    texture
        .save_to_png(output_path)
        .map_err(|e| format!("save_to_png failed: {e}"))?;

    Ok(Some((texture.width(), texture.height())))
}

/// Run the automated `--render-screenshots <dir>` showcase pipeline across the Home overview and
/// all 10 domains in both `UiLocale::ZhCn` (pure Chinese) and `UiLocale::EnUs` (pure English),
/// then quit cleanly.
pub fn schedule_screenshot_capture_sequence(
    app: &libadwaita::Application,
    shell: &StudioShell,
    runtime: &StudioRuntime,
    out_dir: PathBuf,
) {
    shell
        .window
        .set_size_request(STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT);
    shell.window.set_resizable(false);
    // Disable both outer and inner sub-tab stack crossfade transitions during screenshot capture
    // so rapid sequential sub-tab shots never capture mid-fade ghosting.
    {
        let mut cfg = runtime.theme_state.borrow_mut();
        cfg.reduced_motion = true;
        cfg.recompute();
    }
    let snap = runtime.theme_state.borrow().clone();
    shell.coord.set_reduced_motion(true);
    shell.coord.notify_theme_changed(&snap);
    shell
        .stack
        .set_transition_type(gtk4::StackTransitionType::None);

    let paintable = gtk4::WidgetPaintable::new(Some(&shell.window));

    let steps: Vec<ScreenshotStep> = vec![
        (
            "studio-00-home-zh.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::Home);
            }),
        ),
        (
            "studio-01-appearance-zh.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::Appearance);
            }),
        ),
        (
            "studio-02-appearance-en.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::EnUs);
                s.switch_tab(StudioTab::Appearance);
            }),
        ),
        (
            "studio-03-wallpapers-workshop.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::Wallpapers);
            }),
        ),
        (
            "studio-04-display-input.png",
            Box::new(|s, _| s.switch_tab(StudioTab::DisplayInput)),
        ),
        (
            "studio-05-audio-capture.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("audio-master");
            }),
        ),
        (
            "studio-05b-audio-mixer.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("audio-input-quantum");
            }),
        ),
        (
            "studio-05c-audio-capture-rec.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("capture-center");
            }),
        ),
        (
            "studio-05d-audio-ocr-colors.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("capture-ocr-swatches");
            }),
        ),
        (
            "studio-05e-audio-devices-en.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::EnUs);
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("audio-master");
            }),
        ),
        (
            "studio-06-network-remote.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::NetworkRemote);
            }),
        ),
        (
            "studio-07-performance-gaming.png",
            Box::new(|s, _| s.switch_tab(StudioTab::PerformanceGaming)),
        ),
        (
            "studio-08-storage-services.png",
            Box::new(|s, _| s.switch_tab(StudioTab::StorageServices)),
        ),
        (
            "studio-09-packages-security.png",
            Box::new(|s, _| s.switch_tab(StudioTab::PackagesSecurity)),
        ),
        (
            "studio-10-notifications-keybinds.png",
            Box::new(|s, _| s.switch_tab(StudioTab::NotificationsKeybinds)),
        ),
        (
            "studio-11-configs-audit-zh.png",
            Box::new(|s, _| s.switch_tab(StudioTab::ConfigsAudit)),
        ),
        (
            "studio-12-configs-audit-en.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::EnUs);
                s.switch_tab(StudioTab::ConfigsAudit);
            }),
        ),
    ];

    let steps_rc = Rc::new(steps);
    let idx_cell = Rc::new(Cell::new(0_usize));
    let wait_ticks = Rc::new(Cell::new(0_u32));
    // Wait until GTK's `WidgetPaintable::invalidate-contents` fires (or fallback tick budget)
    // after each tab/sub-tab switch so screenshots never capture a stale cached frame.
    let contents_dirty = Rc::new(Cell::new(false));
    {
        let dirty_flag = Rc::clone(&contents_dirty);
        paintable.connect_invalidate_contents(move |_| {
            dirty_flag.set(true);
        });
    }
    let settle_ticks = Rc::new(Cell::new(0_u32));
    let app_c = app.clone();
    let shell_c = shell.clone();
    let rt_c = runtime.clone();

    glib::timeout_add_local_once(Duration::from_millis(320), move || {
        if let Some((_, prep)) = steps_rc.first() {
            contents_dirty.set(false);
            settle_ticks.set(0);
            prep(&shell_c, &rt_c);
            GtkWindowExt::set_focus(&shell_c.window, gtk4::Widget::NONE);
            shell_c.window.queue_resize();
            shell_c.window.queue_draw();
        }

        let steps_loop = Rc::clone(&steps_rc);
        let idx_loop = Rc::clone(&idx_cell);
        let wait_loop = Rc::clone(&wait_ticks);
        let dirty_loop = Rc::clone(&contents_dirty);
        let settle_loop = Rc::clone(&settle_ticks);
        let app_loop = app_c.clone();
        let shell_loop = shell_c.clone();
        let rt_loop = rt_c.clone();
        let dir_loop = out_dir.clone();
        let paintable_loop = paintable.clone();

        glib::timeout_add_local(Duration::from_millis(85), move || {
            let cur = idx_loop.get();
            let Some((filename, _)) = steps_loop.get(cur) else {
                shell_loop.window.close();
                app_loop.quit();
                return glib::ControlFlow::Break;
            };

            let ticks = settle_loop.get() + 1;
            settle_loop.set(ticks);
            // Wait at least 2 ticks AND either a fresh paintable invalidation or 4 ticks (~340ms)
            // so Stack/locale rebuilds always finish laying out and painting before snapshot.
            if ticks < 2 || (!dirty_loop.get() && ticks < 4) {
                shell_loop.window.queue_draw();
                return glib::ControlFlow::Continue;
            }

            let dst = dir_loop.join(filename);
            match try_capture_window_to_png(&shell_loop.window, &paintable_loop, &dst) {
                Ok(Some((w, h))) => {
                    println!("RENDERED: {} ({w}x{h})", dst.display());
                    wait_loop.set(0);
                    dirty_loop.set(false);
                    settle_loop.set(0);
                }
                Ok(None) => {
                    let tries = wait_loop.get() + 1;
                    wait_loop.set(tries);
                    if tries > 35 {
                        eprintln!("ERROR timeout waiting for RenderNode on {}", dst.display());
                        std::process::exit(1);
                    }
                    return glib::ControlFlow::Continue;
                }
                Err(err) => {
                    eprintln!("ERROR rendering {}: {err}", dst.display());
                    std::process::exit(1);
                }
            }

            let next = cur + 1;
            idx_loop.set(next);
            if let Some((_, next_prep)) = steps_loop.get(next) {
                dirty_loop.set(false);
                settle_loop.set(0);
                next_prep(&shell_loop, &rt_loop);
                GtkWindowExt::set_focus(&shell_loop.window, gtk4::Widget::NONE);
                shell_loop.window.queue_resize();
                shell_loop.window.queue_draw();
                glib::ControlFlow::Continue
            } else {
                shell_loop.window.close();
                app_loop.quit();
                glib::ControlFlow::Break
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_shortcuts_map_all_ten_studio_domains() {
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_1), Some(StudioTab::Appearance));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::KP_2), Some(StudioTab::Wallpapers));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_5), Some(StudioTab::NetworkRemote));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_9), Some(StudioTab::NotificationsKeybinds));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_0), Some(StudioTab::ConfigsAudit));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::KP_0), Some(StudioTab::ConfigsAudit));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::a), None);
    }

    #[test]
    fn grouped_nav_layout_lists_every_page_exactly_once_with_home_first() {
        assert_eq!(NAV_LAYOUT[0], NavEntry::Page(StudioTab::Home));
        for tab in StudioTab::ALL {
            let hits = NAV_LAYOUT
                .iter()
                .filter(|e| **e == NavEntry::Page(tab))
                .count();
            assert_eq!(hits, 1, "{tab:?} must appear exactly once in the rail");
            assert_eq!(domain_descriptor(tab).tab, tab);
            for loc in UiLocale::ALL {
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "{}（快捷键 {}）",
                        domain_descriptor(tab).title(loc),
                        tab_shortcut_label(tab)
                    ),
                    UiLocale::EnUs => format!(
                        "{} ({})",
                        domain_descriptor(tab).title(loc),
                        tab_shortcut_label(tab)
                    ),
                };
                validate_single_language_copy(loc, &tip)
                    .unwrap_or_else(|e| panic!("rail tooltip {tip:?} ({loc}) -> {e}"));
            }
        }
        let headers: Vec<NavGroup> = NAV_LAYOUT
            .iter()
            .filter_map(|e| match e {
                NavEntry::Header(g) => Some(*g),
                NavEntry::Page(_) => None,
            })
            .collect();
        assert_eq!(
            headers,
            vec![NavGroup::Everyday, NavGroup::ConnectPerf, NavGroup::System]
        );
        for g in headers {
            for loc in UiLocale::ALL {
                validate_single_language_copy(loc, g.title(loc)).unwrap();
            }
        }
        // No header may sit directly after another header or at the very end.
        for pair in NAV_LAYOUT.windows(2) {
            assert!(!matches!(pair, [NavEntry::Header(_), NavEntry::Header(_)]));
        }
        assert!(matches!(NAV_LAYOUT[NAV_LAYOUT.len() - 1], NavEntry::Page(_)));
    }

    #[test]
    fn nav_history_tracks_back_forward_dedups_bounds_and_formats_single_language_tips() {
        let mut h = NavHistory::new(StudioTab::Home);
        assert!(!h.can_go_back());
        assert!(!h.can_go_forward());
        assert_eq!(h.len(), 1);

        // Consecutive identical pushes deduplicate cleanly.
        h.push(StudioTab::Home, None);
        assert_eq!(h.len(), 1);

        h.push(StudioTab::ConfigsAudit, Some("pacnew-resolver".into()));
        h.push(StudioTab::ConfigsAudit, Some("pacnew-resolver".into()));
        assert_eq!(h.len(), 2);
        assert!(h.can_go_back());
        assert!(!h.can_go_forward());

        let prev = h.go_back().expect("must return to Home");
        assert_eq!(prev.tab, StudioTab::Home);
        assert_eq!(prev.card_id, None);
        assert!(!h.can_go_back());
        assert!(h.can_go_forward());

        // Replay guard ignores pushes during Back/Forward transitions.
        h.replaying = true;
        h.push(StudioTab::Appearance, None);
        h.replaying = false;
        assert_eq!(h.len(), 2);

        let fwd = h.go_forward().expect("must step forward to pacnew-resolver");
        assert_eq!(fwd.tab, StudioTab::ConfigsAudit);
        assert_eq!(fwd.card_id.as_deref(), Some("pacnew-resolver"));

        // Navigating to a new page after going back truncates stale forward tail.
        let _ = h.go_back();
        h.push(StudioTab::PerformanceGaming, Some("perf-device-tree".into()));
        assert!(!h.can_go_forward());
        assert_eq!(h.len(), 2);

        // Bounded capacity <= MAX_NAV_HISTORY (32)
        for i in 0..48 {
            let tab = StudioTab::ALL[i % StudioTab::ALL.len()];
            h.push(tab, Some(format!("card-{i}")));
        }
        assert_eq!(h.len(), MAX_NAV_HISTORY);

        // Back button tooltips pass strict single-language validation for all 11 tabs.
        for loc in UiLocale::ALL {
            let none_tip = format_back_button_tooltip(None, loc);
            assert_eq!(validate_single_language_copy(loc, &none_tip), Ok(()));
            for tab in StudioTab::ALL {
                let tip = format_back_button_tooltip(Some(tab), loc);
                assert_eq!(validate_single_language_copy(loc, &tip), Ok(()));
            }
        }
    }
}
