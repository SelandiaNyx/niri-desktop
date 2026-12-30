//! Widget tree construction, pure single-language `tr()` copy helpers, result-row
//! rendering, live locale refresh, and list repopulation for the `Ctrl+K` jump overlay.
//!
//! - **Owns**: `OverlayWidgets`, `build_overlay_widgets`, `build_repopulate_fn`,
//!   `build_refresh_locale_fn`, and pure `tr()` copy helpers.
//! - **Does NOT own**: Keyboard/click controllers (`shortcuts`, `actions`) or catalog
//!   assembly/ranking (`crate::search_jump`).
//! - **Safety & purity invariants**:
//!   - All dynamic text rendered in result rows passes through `sanitize::sanitize_jump_label`.
//!   - All static labels use pure single-language `tr()` copy verified by unit tests.
//!   - Returned closures hold `glib::WeakRef` widget handles only.

use std::cell::RefCell;
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::actions::JumpOverlayState;
use super::applications::{Hit, combine};
use super::sanitize::{
    MAX_JUMP_BADGE_CHARS, MAX_JUMP_SUBTITLE_CHARS, MAX_JUMP_TITLE_CHARS, sanitize_jump_label,
};
use crate::domains::{build_empty_state, configure_ellipsize, set_pointer};
use crate::search_jump::{JumpAction, JumpItem, ScoredJumpItem, search_jump_catalog};
use crate::window::nav_history::RefreshJumpLocaleFn;

/// Maximum number of ranked results rendered inside the `Ctrl+K` jump list.
pub(super) const MAX_JUMP_RESULTS: usize = 14;

/// Sanitize a live or programmatic query before fuzzy search so embedded Unicode Bidi/control
/// characters never glue onto tokens or bypass the query length bound.
pub(super) fn search_sanitized_jumps(catalog: &[JumpItem], query: &str) -> Vec<ScoredJumpItem> {
    let clean_query = super::sanitize::sanitize_query_seed(query);
    if !clean_query.is_empty() {
        return search_jump_catalog(catalog, &clean_query, MAX_JUMP_RESULTS);
    }
    // Show useful first steps across pages before filling the remainder
    // in catalog order. The original first slice mostly covered Home.
    const FIRST: &[&str] = &[
        "pkg-browser",
        "services-systemd",
        "perf-processes",
        "configs-editor",
        "keybinds-table",
        "home-overview",
        "appearance-presets",
        "net-wifi",
    ];
    let mut initial = Vec::with_capacity(MAX_JUMP_RESULTS);
    for id in FIRST {
        if let Some(item) = catalog.iter().find(
            |item| matches!(item.action, JumpAction::NavigateCard {card_id,..} if card_id == *id),
        ) {
            initial.push(item);
        }
    }
    for item in catalog {
        if initial.len() == MAX_JUMP_RESULTS {
            break;
        }
        if !initial.iter().any(|first| std::ptr::eq(*first, item)) {
            initial.push(item);
        }
    }
    initial
        .into_iter()
        .enumerate()
        .map(|(index, item)| ScoredJumpItem {
            item: item.clone(),
            score: 1000 - index as i64,
        })
        .collect()
}

/// Overlay widget handles created once per Studio window.
pub(super) struct OverlayWidgets {
    pub scrim: gtk4::Box,
    pub dialog: gtk4::Box,
    pub dialog_revealer: gtk4::Revealer,
    pub title_lbl: gtk4::Label,
    pub esc_hint: gtk4::Label,
    pub search_entry: gtk4::SearchEntry,
    pub results_scroll: gtk4::ScrolledWindow,
    pub results_list: gtk4::ListBox,
}

pub(super) fn overlay_title(loc: UiLocale) -> &'static str {
    tr(loc, "全局设置与快捷键跳转", "Command & Setting Quick Jump")
}

pub(super) fn overlay_hint(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "上下键选择 · Enter 跳转 · Esc 关闭",
        "Up/Down Select · Enter Jump · Esc Close",
    )
}

pub(super) fn overlay_placeholder(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "搜索已安装应用、服务、进程、配置文件或快捷键…",
        "Find apps, services, processes, settings, or shortcuts…",
    )
}

pub(super) fn empty_state_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "未找到匹配的应用、设置或快捷键",
        "No matching apps, settings or shortcuts",
    )
}

pub(super) fn empty_state_body(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "试试“已安装应用”“服务”“进程”或“配置文件”，再在对应列表中查找。",
        "Try “installed apps”, “services”, “processes” or “config files”, then search in that list.",
    )
}

/// Construct the translucent scrim, centered dialog, search entry, scrolled results list,
/// and crossfade revealer, mounting the scrim onto `overlay_host`.
pub(super) fn build_overlay_widgets(
    overlay_host: &gtk4::Overlay,
    init_loc: UiLocale,
    reduced_motion: bool,
) -> OverlayWidgets {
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
    let title_lbl = gtk4::Label::new(Some(overlay_title(init_loc)));
    title_lbl.add_css_class("nd-overline");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);

    let esc_hint = gtk4::Label::new(Some(overlay_hint(init_loc)));
    esc_hint.add_css_class("nd-caption");
    header_row.append(&title_lbl);
    header_row.append(&esc_hint);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(overlay_placeholder(init_loc))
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
        .transition_duration(if reduced_motion { 0 } else { 110 })
        .reveal_child(false)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Start)
        .child(&dialog)
        .build();
    scrim.append(&dialog_revealer);
    overlay_host.add_overlay(&scrim);

    OverlayWidgets {
        scrim,
        dialog,
        dialog_revealer,
        title_lbl,
        esc_hint,
        search_entry,
        results_scroll,
        results_list,
    }
}

fn build_empty_row(loc: UiLocale) -> gtk4::ListBoxRow {
    let empty_row = gtk4::ListBoxRow::new();
    empty_row.set_selectable(false);
    empty_row.set_activatable(false);
    empty_row.set_focusable(false);
    let empty_box = build_empty_state(
        "system-search-symbolic",
        empty_state_title(loc),
        empty_state_body(loc),
    );
    empty_row.set_child(Some(&empty_box));
    empty_row
}

fn build_result_row(hit: &Hit, loc: UiLocale) -> gtk4::ListBoxRow {
    let (title, description, badge_label) = match hit {
        Hit::Setting(item) => (item.title(loc), item.subtitle(loc), item.badge(loc)),
        Hit::Application(app) => (
            app.title.as_str(),
            app.id(),
            tr(loc, "定位应用", "Show in apps"),
        ),
    };
    let row = gtk4::ListBoxRow::new();
    set_pointer(&row);
    let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    text_col.set_hexpand(true);

    let clean_title = sanitize_jump_label(title, MAX_JUMP_TITLE_CHARS);
    let top_lbl = gtk4::Label::new(Some(&clean_title));
    top_lbl.add_css_class("nd-nav-title");
    top_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&top_lbl, 52);

    let clean_sub = sanitize_jump_label(description, MAX_JUMP_SUBTITLE_CHARS);
    let sub_lbl = gtk4::Label::new(Some(&clean_sub));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sub_lbl, 64);

    if matches!(hit, Hit::Application(_)) {
        top_lbl.add_css_class("nd-user-content");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_tooltip_text(Some(&clean_sub));
    }
    text_col.append(&top_lbl);
    text_col.append(&sub_lbl);

    let clean_badge = sanitize_jump_label(badge_label, MAX_JUMP_BADGE_CHARS);
    let badge = gtk4::Label::new(Some(&clean_badge));
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-badge-accent");
    badge.set_valign(gtk4::Align::Center);

    hbox.append(&text_col);
    hbox.append(&badge);
    row.set_child(Some(&hbox));
    row
}

/// Build the closure that searches `catalog` and repopulates `results_list` (via `WeakRef`).
pub(super) fn build_repopulate_fn(
    catalog: &Rc<RefCell<Vec<JumpItem>>>,
    widgets: &OverlayWidgets,
    state: &JumpOverlayState,
    theme_state: &Rc<RefCell<crate::runtime::ActiveThemeConfig>>,
) -> Rc<dyn Fn(&str)> {
    let cat = Rc::clone(catalog);
    let apps = Rc::clone(&state.applications);
    let list_w = widgets.results_list.downgrade();
    let hits_ref = Rc::clone(&state.current_hits);
    let rendered = Rc::clone(&state.rendered);
    let scroller = widgets.results_scroll.downgrade();
    let theme_ref = Rc::clone(theme_state);

    Rc::new(move |query: &str| {
        let Some(list_now) = list_w.upgrade() else {
            return;
        };
        let loc = theme_ref.borrow().locale;
        rendered.take();
        hits_ref.borrow_mut().clear();
        list_now.set_sensitive(false);
        while let Some(c) = list_now.first_child() {
            list_now.remove(&c);
        }
        let query = super::sanitize::sanitize_query_seed(query);
        let settings = search_sanitized_jumps(&cat.borrow(), &query);
        let ranked = combine(settings, &apps, &query, loc, MAX_JUMP_RESULTS);
        if ranked.is_empty() {
            list_now.append(&build_empty_row(loc));
        } else {
            for hit in &ranked {
                list_now.append(&build_result_row(hit, loc));
            }
            if let Some(first) = list_now.row_at_index(0) {
                list_now.select_row(Some(&first));
            }
        }
        // An old scroll position can leave the newly selected first item
        // off screen even though Enter would still activate it.
        if let Some(scroller) = scroller.upgrade() {
            let adjustment = scroller.vadjustment();
            adjustment.set_value(adjustment.lower());
        }
        *hits_ref.borrow_mut() = ranked;
        rendered.replace(Some(query));
        list_now.set_sensitive(true);
    })
}

/// Build the live-locale refresh closure holding only `glib::WeakRef` widget handles.
pub(super) fn build_refresh_locale_fn(
    widgets: &OverlayWidgets,
    repopulate: &Rc<dyn Fn(&str)>,
) -> RefreshJumpLocaleFn {
    let t_w = widgets.title_lbl.downgrade();
    let e_w = widgets.esc_hint.downgrade();
    let s_w = widgets.search_entry.downgrade();
    let repop = Rc::clone(repopulate);

    Rc::new(move |loc: UiLocale| {
        if let Some(t) = t_w.upgrade() {
            t.set_text(overlay_title(loc));
        }
        if let Some(e) = e_w.upgrade() {
            e.set_text(overlay_hint(loc));
        }
        if let Some(s) = s_w.upgrade() {
            s.set_placeholder_text(Some(overlay_placeholder(loc)));
            repop(&s.text());
        }
    })
}
