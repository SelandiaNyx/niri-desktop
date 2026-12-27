//! Studio window dimensions, `NAV_LAYOUT` descriptor table, `NavHistory` back/forward
//! stack, `StudioShell` handle, and chrome copy formatting helpers.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gdk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::{ColorMode, tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};

use crate::{STUDIO_DOMAINS, StudioDomainDescriptor};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioInitialData;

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
                if i64::from(geom.width()) * i64::from(geom.height())
                    > i64::from(best_w) * i64::from(best_h)
                {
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
pub(super) type RefreshJumpLocaleFn = Rc<dyn Fn(UiLocale)>;
pub(super) type CloseJumpFn = Rc<dyn Fn()>;
pub(super) type NavigateCardFn = Rc<dyn Fn(StudioTab, &str, bool)>;
pub(super) type RecordHistoryFn = Rc<dyn Fn(StudioTab, Option<&str>)>;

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

pub(super) type RowTabMap = Rc<RefCell<HashMap<i32, StudioTab>>>;
pub(super) type TabRowMap = Rc<RefCell<HashMap<StudioTab, gtk4::ListBoxRow>>>;

pub(super) const MAX_NAV_HISTORY: usize = 32;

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
    pub(super) replaying: bool,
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

pub(super) fn format_back_button_tooltip(prev_tab: Option<StudioTab>, loc: UiLocale) -> String {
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
    pub(super) switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    pub(super) navigate_card_fn: NavigateCardFn,
    pub(super) go_back_fn: Rc<dyn Fn() -> bool>,
    pub(super) go_forward_fn: Rc<dyn Fn() -> bool>,
    pub(super) can_go_back_fn: Rc<dyn Fn() -> bool>,
    pub(super) can_go_forward_fn: Rc<dyn Fn() -> bool>,
    pub(super) history_len_fn: Rc<dyn Fn() -> usize>,
    pub(super) toggle_jump_fn: ToggleJumpFn,
    pub(super) open_oobe_fn: Rc<dyn Fn(usize)>,
    pub(super) close_oobe_fn: Rc<dyn Fn()>,
    pub(super) is_oobe_open_fn: Rc<dyn Fn() -> bool>,
    pub(super) set_locale_fn: Rc<dyn Fn(UiLocale)>,
    pub(super) apply_hydrated_fn: Rc<dyn Fn(StudioInitialData)>,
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

    /// Open the first-run OOBE welcome wizard overlay at `step` (`0..=3`).
    pub fn open_oobe_wizard(&self, step: usize) {
        (self.open_oobe_fn)(step);
    }

    /// Close the OOBE welcome wizard overlay if visible.
    pub fn close_oobe_wizard(&self) {
        (self.close_oobe_fn)();
    }

    /// Return `true` while the OOBE welcome wizard overlay is visible.
    pub fn is_oobe_open(&self) -> bool {
        (self.is_oobe_open_fn)()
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

pub(super) fn format_window_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "NiriDesk Studio — 系统设置中心",
        "NiriDesk Studio — System Settings",
    )
}

pub(super) fn format_niri_version_badge(niri_version: Option<&str>, loc: UiLocale) -> String {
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

pub(super) fn format_ipc_status_line(online: bool, pid: Option<u32>, loc: UiLocale) -> String {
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

pub(super) fn hdr_mode_tip(mode: ColorMode, loc: UiLocale) -> &'static str {
    if mode.is_dark() {
        tr(loc, "切换为浅色模式", "Switch to Light mode")
    } else {
        tr(loc, "切换为深色模式", "Switch to Dark mode")
    }
}

pub(super) fn hdr_mode_icon_name(mode: ColorMode) -> &'static str {
    if mode.is_dark() {
        "weather-clear-symbolic"
    } else {
        "weather-clear-night-symbolic"
    }
}
