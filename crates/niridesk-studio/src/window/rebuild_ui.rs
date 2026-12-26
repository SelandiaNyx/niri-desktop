//! Shared in-place UI rebuilder (`build_rebuild_all_fn`) powering `<10ms` live locale
//! switching and full async hydration across the rail and all 11 domain stack pages.

use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_design::{CornerProfile, tr};
use niridesk_ipc::{StudioTab, UiLocale};

use super::nav_history::{
    NAV_LAYOUT, NavEntry, RefreshJumpLocaleFn, RowTabMap, TabRowMap, domain_descriptor,
    format_ipc_status_line, format_niri_version_badge, format_window_title, hdr_mode_icon_name,
    hdr_mode_tip, nav_badge_tone_class, tab_shortcut_label,
};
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
use crate::domains::{DomainCoordinator, safe_icon, set_pointer};
use crate::i18n_helpers::localize_gtk_stock_chrome;
use crate::runtime::{StudioInitialData, StudioRuntime};
use crate::search_jump::{JumpItem, build_jump_catalog};
use crate::style::{archetype_css_class, generate_studio_css};

const MAX_NIRI_VERSION_CHARS: usize = 64;

/// Canonical 17-character set of Unicode Bidi controls, word joiner, zero-width marks, and BOM.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Normalize external `niri --version` output before badge formatting (matching
/// `window_build/sanitize.rs` and `wire_hooks.rs`): collapse whitespace to single ASCII `' '`
/// before stripping control and Bidi/zero-width format characters, bounded to 64 chars.
fn sanitize_niri_version_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_NIRI_VERSION_CHARS.saturating_mul(4)));
    let (mut len, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space |= !out.is_empty();
        } else if !ch.is_control() && !is_bidi_or_invisible_format(ch) {
            if len.saturating_add(usize::from(pending_space) + 1) > MAX_NIRI_VERSION_CHARS {
                truncated = true;
                break;
            }
            if std::mem::take(&mut pending_space) {
                out.push(' ');
                len += 1;
            }
            out.push(ch);
            len += 1;
        }
    }
    if truncated {
        while len >= MAX_NIRI_VERSION_CHARS && out.pop().is_some() {
            len -= 1;
        }
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

pub(super) fn build_domain_page(
    tab: StudioTab,
    rt: &StudioRuntime,
    data: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::Widget {
    match tab {
        StudioTab::Home => build_home_dashboard_domain(rt, data, coord).upcast(),
        StudioTab::Appearance => build_appearance_domain(rt, data, coord).upcast(),
        StudioTab::Wallpapers => build_wallpapers_domain(rt, data, coord).upcast(),
        StudioTab::DisplayInput => build_display_input_domain(rt, data, coord).upcast(),
        StudioTab::AudioCapture => build_audio_capture_domain(rt, data, coord).upcast(),
        StudioTab::NetworkRemote => build_network_remote_domain(rt, data, coord).upcast(),
        StudioTab::PerformanceGaming => build_performance_gaming_domain(rt, data, coord).upcast(),
        StudioTab::StorageServices => build_storage_services_domain(rt, data, coord).upcast(),
        StudioTab::PackagesSecurity => build_packages_security_domain(rt, data, coord).upcast(),
        StudioTab::NotificationsKeybinds => {
            build_notifications_keybinds_domain(rt, data, coord).upcast()
        }
        StudioTab::ConfigsAudit => build_configs_audit_domain(rt, data, coord).upcast(),
    }
}

pub(super) struct RebuildUiCtx<'a> {
    pub(super) window: &'a libadwaita::ApplicationWindow,
    pub(super) stack: &'a gtk4::Stack,
    pub(super) nav_list: &'a gtk4::ListBox,
    pub(super) suppress_nav_signal: &'a Rc<Cell<bool>>,
    pub(super) row_tab_map: &'a RowTabMap,
    pub(super) tab_row_map: &'a TabRowMap,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) runtime: &'a StudioRuntime,
    pub(super) data_state: &'a Rc<RefCell<StudioInitialData>>,
    pub(super) css_provider: &'a gtk4::CssProvider,
    pub(super) activate_tab_only_fn: &'a Rc<dyn Fn(StudioTab)>,
    pub(super) sync_back_btn_fn: &'a Rc<dyn Fn()>,
    pub(super) jump_catalog: &'a Rc<RefCell<Vec<JumpItem>>>,
    pub(super) refresh_jump_locale_fn: &'a RefreshJumpLocaleFn,
    pub(super) refresh_oobe_locale_fn: &'a Rc<dyn Fn(UiLocale)>,
    pub(super) hdr_brand: &'a gtk4::Label,
    pub(super) niri_badge: &'a gtk4::Label,
    pub(super) hdr_mode_btn: &'a gtk4::Button,
    pub(super) hdr_mode_icon: &'a gtk4::Image,
    pub(super) hdr_loc_btn: &'a gtk4::Button,
    pub(super) rj_lbl: &'a gtk4::Label,
    pub(super) footer_ipc_dot: &'a gtk4::Box,
    pub(super) footer_ipc_val: &'a gtk4::Label,
}

pub(super) fn build_rebuild_all_fn(ctx: RebuildUiCtx<'_>) -> Rc<dyn Fn()> {
    let win_weak = ctx.window.downgrade();
    let st_weak = ctx.stack.downgrade();
    let nl_weak = ctx.nav_list.downgrade();
    let sup = Rc::clone(ctx.suppress_nav_signal);
    let row_tab_r = Rc::clone(ctx.row_tab_map);
    let tab_row_r = Rc::clone(ctx.tab_row_map);
    let coord_r = ctx.coord.clone();
    let rt_r = ctx.runtime.clone();
    let data_r = Rc::clone(ctx.data_state);
    let prov = ctx.css_provider.clone();
    let sw_fn = Rc::clone(ctx.activate_tab_only_fn);
    let sync_back = Rc::clone(ctx.sync_back_btn_fn);
    let jump_cat_r = Rc::clone(ctx.jump_catalog);
    let refresh_jump_loc = Rc::clone(ctx.refresh_jump_locale_fn);
    let refresh_oobe_loc = Rc::clone(ctx.refresh_oobe_locale_fn);

    let hdr_brand_w = ctx.hdr_brand.downgrade();
    let niri_badge_w = ctx.niri_badge.downgrade();
    let hdr_mode_w = ctx.hdr_mode_btn.downgrade();
    let hdr_mode_icon_w = ctx.hdr_mode_icon.downgrade();
    let hdr_loc_w = ctx.hdr_loc_btn.downgrade();
    let rj_lbl_w = ctx.rj_lbl.downgrade();
    let footer_ipc_dot_w = ctx.footer_ipc_dot.downgrade();
    let footer_ipc_val_w = ctx.footer_ipc_val.downgrade();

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
                let clean_ver = data
                    .niri_version
                    .as_deref()
                    .map(sanitize_niri_version_input);
                w.set_text(&format_niri_version_badge(clean_ver.as_deref(), loc));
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
                let mut new_row_tabs = Vec::with_capacity(StudioTab::ALL.len());
                let mut new_tab_rows = Vec::with_capacity(StudioTab::ALL.len());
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
                            new_row_tabs.push((row.index(), tab));
                            new_tab_rows.push((tab, row));
                        }
                    }
                }
                let mut row_tabs = row_tab_r.borrow_mut();
                let mut tab_rows = tab_row_r.borrow_mut();
                row_tabs.clear();
                tab_rows.clear();
                row_tabs.extend(new_row_tabs);
                tab_rows.extend(new_tab_rows);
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

                let reduced_motion_w = Rc::downgrade(&coord_r.reduced_motion);
                coord_r.on_theme_changed(move |new_cfg| {
                    if let Some(rm) = reduced_motion_w.upgrade() {
                        rm.set(new_cfg.reduced_motion);
                    }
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
            refresh_oobe_loc(loc);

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
}
