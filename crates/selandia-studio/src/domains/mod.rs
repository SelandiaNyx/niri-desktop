//! Shared domain UI primitives, scroll-and-flash card anchor registry, and cross-domain hooks.

pub mod audio_streams;
pub mod display_layout;
pub mod keybinds_config;
pub mod network_bluetooth;
pub mod performance_hardware;
pub mod visual_themes;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_ipc::StudioTab;

use crate::runtime::ActiveThemeConfig;

type ThemeListener = Box<dyn Fn(&ActiveThemeConfig)>;
pub type StrHook = Rc<RefCell<Option<Box<dyn Fn(&str)>>>>;

/// Shared coordinator connecting the shell window, `Ctrl+K` jump bar, and all 6 domains.
#[derive(Clone)]
pub struct DomainCoordinator {
    cards: Rc<RefCell<HashMap<&'static str, (gtk4::ScrolledWindow, gtk4::Widget)>>>,
    theme_listeners: Rc<RefCell<Vec<ThemeListener>>>,
    pub apply_preset_hook: StrHook,
    pub inspect_keybind_hook: StrHook,
    pub active_tab: Rc<RefCell<StudioTab>>,
    pub overlay_host: gtk4::Overlay,
}

impl DomainCoordinator {
    pub fn new(overlay_host: gtk4::Overlay, initial_tab: StudioTab) -> Self {
        Self {
            cards: Rc::new(RefCell::new(HashMap::new())),
            theme_listeners: Rc::new(RefCell::new(Vec::new())),
            apply_preset_hook: Rc::new(RefCell::new(None)),
            inspect_keybind_hook: Rc::new(RefCell::new(None)),
            active_tab: Rc::new(RefCell::new(initial_tab)),
            overlay_host,
        }
    }

    pub fn register_card(
        &self,
        card_id: &'static str,
        scroller: &gtk4::ScrolledWindow,
        card: &impl IsA<gtk4::Widget>,
    ) {
        self.cards
            .borrow_mut()
            .insert(card_id, (scroller.clone(), card.upcast_ref::<gtk4::Widget>().clone()));
    }

    pub fn on_theme_changed(&self, listener: impl Fn(&ActiveThemeConfig) + 'static) {
        self.theme_listeners.borrow_mut().push(Box::new(listener));
    }

    pub fn notify_theme_changed(&self, cfg: &ActiveThemeConfig) {
        for cb in self.theme_listeners.borrow().iter() {
            cb(cfg);
        }
    }

    /// Scroll `card_id`'s parent `ScrolledWindow` to bring `card_id` into focus and flash its border.
    pub fn scroll_and_flash_card(&self, card_id: &str) {
        let entry = self.cards.borrow().get(card_id).cloned();
        let Some((scroller, card)) = entry else {
            return;
        };

        card.add_css_class("jump-flash");
        let scroller_clone = scroller.clone();
        let card_clone = card.clone();
        glib::timeout_add_local_once(Duration::from_millis(45), move || {
            if let Some(content) = scroller_clone.child()
                && let Some(bounds) = card_clone.compute_bounds(&content)
            {
                let vadj = scroller_clone.vadjustment();
                let target_y = f64::from(bounds.y()) - 14.0;
                vadj.set_value(target_y.max(0.0));
            }
        });

        glib::timeout_add_local_once(Duration::from_millis(950), move || {
            card.remove_css_class("jump-flash");
        });
    }
}

/// Set pointer cursor via GTK4 widget API (never forbidden CSS `cursor:`).
pub fn set_pointer(widget: &impl IsA<gtk4::Widget>) {
    widget.set_cursor_from_name(Some("pointer"));
}

/// Create a `gtk4::Image` guaranteed to resolve in the active `GtkIconTheme` (zero missing-glyph boxes).
pub fn safe_icon(preferred: Option<&str>, fallback: &str) -> gtk4::Image {
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        if let Some(p) = preferred
            && !p.is_empty()
            && theme.has_icon(p)
        {
            return gtk4::Image::from_icon_name(p);
        }
        if theme.has_icon(fallback) {
            return gtk4::Image::from_icon_name(fallback);
        }
    }
    gtk4::Image::from_icon_name("emblem-system-symbolic")
}

/// Configure single-line end-ellipsized label via Pango (never forbidden CSS `text-overflow:`).
pub fn configure_ellipsize(label: &gtk4::Label, max_chars: i32) {
    label.set_single_line_mode(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    if max_chars > 0 {
        label.set_max_width_chars(max_chars);
    }
}

/// Create a standard scrollable domain page container (`nyx-domain-page`).
pub fn create_domain_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nyx-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    page_box.add_css_class("nyx-domain-page");
    page_box.set_hexpand(true);
    scroller.set_child(Some(&page_box));
    (scroller, page_box)
}

/// Build the asymmetric editorial hero banner at the top of a domain.
pub fn build_domain_hero(
    domain_code: &str,
    title_zh: &str,
    title_en: &str,
    subtitle: &str,
    initial_badge: &str,
) -> (gtk4::Box, gtk4::Label) {
    let hero = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    hero.add_css_class("nyx-domain-hero");
    hero.set_hexpand(true);

    let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    left_col.set_hexpand(true);

    let overline = gtk4::Label::new(Some(&format!("{domain_code}  //  {title_en}")));
    overline.add_css_class("nyx-overline");
    overline.set_halign(gtk4::Align::Start);

    let headline = gtk4::Label::new(Some(title_zh));
    headline.add_css_class("nyx-headline");
    headline.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nyx-caption");
    sub.set_halign(gtk4::Align::Start);
    sub.set_wrap(true);
    sub.set_xalign(0.0);

    left_col.append(&overline);
    left_col.append(&headline);
    left_col.append(&sub);

    let badge = gtk4::Label::new(Some(initial_badge));
    badge.add_css_class("nyx-badge");
    badge.add_css_class("nyx-badge-accent");
    badge.add_css_class("nyx-tabular");
    badge.set_valign(gtk4::Align::Start);

    hero.append(&left_col);
    hero.append(&badge);
    (hero, badge)
}

/// Build a structured `.nyx-domain-card` with bilingual header & optional right-hand widget/badge.
pub fn build_section_card(
    title_zh: &str,
    title_en: &str,
    subtitle: Option<&str>,
) -> (gtk4::Box, gtk4::Box, gtk4::Box) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    card.add_css_class("nyx-domain-card");
    card.set_hexpand(true);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    header_row.set_hexpand(true);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    title_col.set_hexpand(true);

    let title_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let lbl_zh = gtk4::Label::new(Some(title_zh));
    lbl_zh.add_css_class("nyx-section-title");
    lbl_zh.set_halign(gtk4::Align::Start);

    let lbl_en = gtk4::Label::new(Some(title_en));
    lbl_en.add_css_class("nyx-overline");
    lbl_en.set_valign(gtk4::Align::Baseline);

    title_line.append(&lbl_zh);
    title_line.append(&lbl_en);
    title_col.append(&title_line);

    if let Some(sub_txt) = subtitle {
        let sub_lbl = gtk4::Label::new(Some(sub_txt));
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.set_halign(gtk4::Align::Start);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        title_col.append(&sub_lbl);
    }

    let header_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    header_actions.set_valign(gtk4::Align::Center);

    header_row.append(&title_col);
    header_row.append(&header_actions);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.set_hexpand(true);

    card.append(&header_row);
    card.append(&body);

    (card, header_actions, body)
}
