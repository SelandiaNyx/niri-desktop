//! `Spatial Rail` Start Zone: Live Running Applications Bar (`.nd-app-dock-btn`).
//!
//! ## What This Module Owns
//! - Grouping live Niri windows by normalized `app_id` with per-window column pips and a `+N`
//!   overview overflow trigger when more than 12 app groups are open.
//! - Matching running window `app_id` values against scanned `DesktopAppEntry` metadata and
//!   resolving icons via theme or file path.
//! - Left-click group window cycling, middle-click close, and right-click GTK4 Popover window
//!   switcher/actions (`FocusWindow` / `CloseWindow`).
//!
//! ## What This Module Does NOT Own
//! - Shared `gtk4::Popover` retirement and `KeyboardMode` restoration (`super::present_rail_popover`).
//! - Niri workspace strip (`workspaces`) or SNI system tray icons (`sni_tray_ui`).

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, NiriWindow};
use tokio::sync::mpsc::UnboundedSender;

use super::layout_reflow::RailCellDims;
use super::tooltip_pill::{format_gtk4_fallback_tooltip, resolve_running_app_identity};
use super::{
    ActiveRailPopoverSlot, present_rail_popover, retire_existing_popover, set_accessible_tooltip,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::clear_box_children;
use crate::surfaces::mpris_shared::sanitize_mpris_text;

/// Live running applications strip state owned inside the rail Start Zone.
pub(super) struct RunningAppsSection {
    pub running_apps_box: gtk4::Box,
    apps_sig: Rc<Cell<u64>>,
    ui_tx: UnboundedSender<UiEvent>,
}

/// Construct the empty running applications dock container.
pub(super) fn build(item_gap: i32, ui_tx: &UnboundedSender<UiEvent>) -> RunningAppsSection {
    let running_apps_box = gtk4::Box::new(gtk4::Orientation::Vertical, item_gap);
    running_apps_box.set_halign(gtk4::Align::Center);
    running_apps_box.set_valign(gtk4::Align::Center);
    running_apps_box.set_visible(false);
    RunningAppsSection {
        running_apps_box,
        apps_sig: Rc::new(Cell::new(0)),
        ui_tx: ui_tx.clone(),
    }
}

impl RunningAppsSection {
    /// Rebuild grouped `.nd-app-dock-btn` dock buttons when live windows, desktop apps, or rail
    /// geometry change (skipped while a right-click popover is open so its anchor stays alive).
    /// Returns `true` when at least one running window is present.
    pub fn rebuild(
        &self,
        model: &ShellModel,
        horizontal: bool,
        rail_w: i32,
        max_groups: usize,
        rail_window: &gtk4::ApplicationWindow,
        active_popover: &ActiveRailPopoverSlot,
    ) -> bool {
        let has_windows = !model.niri.windows.is_empty();
        // Only defer rebuild when a popover is anchored to THIS island window (not e.g. SNI tray
        // popovers living on `telemetry_window` in `FloatingIslands` mode).
        if active_popover
            .borrow()
            .as_ref()
            .is_some_and(|(_, owner_win)| owner_win == rail_window)
        {
            return has_windows;
        }
        let max_visible = max_groups.clamp(1, 12);
        let loc = model.locale();
        let dims = RailCellDims::for_rail(rail_w);
        let mut sorted_wins: Vec<&NiriWindow> = model.niri.windows.values().collect();
        sorted_wins.sort_by(|a, b| {
            a.workspace_id
                .cmp(&b.workspace_id)
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut hasher = DefaultHasher::new();
        loc.as_code().hash(&mut hasher);
        horizontal.hash(&mut hasher);
        rail_w.hash(&mut hasher);
        max_visible.hash(&mut hasher);
        model.snapshot.rail_style.hash(&mut hasher);
        model.desktop_apps.len().hash(&mut hasher);
        model.desktop_apps_gen.hash(&mut hasher);
        sorted_wins.len().hash(&mut hasher);
        for ws in &model.niri.workspaces {
            ws.id.hash(&mut hasher);
            ws.idx.hash(&mut hasher);
        }
        for w in &sorted_wins {
            w.id.hash(&mut hasher);
            w.app_id.hash(&mut hasher);
            w.title.hash(&mut hasher);
            w.is_focused.hash(&mut hasher);
            w.workspace_id.hash(&mut hasher);
        }
        let sig = hasher.finish();
        if self.apps_sig.get() == sig {
            return has_windows;
        }
        self.apps_sig.set(sig);

        clear_box_children(&self.running_apps_box);
        if sorted_wins.is_empty() {
            self.running_apps_box.set_visible(false);
            return false;
        }
        self.running_apps_box.set_visible(true);

        let mut groups: Vec<(String, Vec<NiriWindow>)> = Vec::new();
        for win in sorted_wins {
            let group_key = win
                .app_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| format!("window-{}", win.id));
            if let Some((_, list)) = groups.iter_mut().find(|(k, _)| k == &group_key) {
                list.push(win.clone());
            } else {
                groups.push((group_key, vec![win.clone()]));
            }
        }

        let total_groups = groups.len();
        for (_key, wins) in groups.into_iter().take(max_visible) {
            let any_focused = wins.iter().any(|w| w.is_focused);
            let primary_win = wins.iter().find(|w| w.is_focused).unwrap_or(&wins[0]);
            let app_entry = primary_win
                .app_id
                .as_deref()
                .and_then(|aid| match_desktop_app(aid, &model.desktop_apps));

            let btn = gtk4::Button::new();
            btn.add_css_class("nd-app-dock-btn");
            if horizontal {
                btn.set_size_request(-1, dims.cell_dim);
            } else {
                btn.set_size_request(dims.cell_dim, dims.cell_dim);
            }
            btn.set_cursor_from_name(Some("pointer"));
            if any_focused {
                btn.add_css_class("focused");
            }

            let content = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            content.set_halign(gtk4::Align::Center);
            content.set_valign(gtk4::Align::Center);

            let img = build_app_dock_icon(app_entry, primary_win.app_id.as_deref());
            img.set_pixel_size(20);
            content.append(&img);

            let pips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
            pips_row.set_halign(gtk4::Align::Center);
            for w in wins.iter().take(4) {
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("nd-column-pip");
                if w.is_focused {
                    dot.add_css_class("active");
                }
                pips_row.append(&dot);
            }
            content.append(&pips_row);
            btn.set_child(Some(&content));

            let ws_idx = primary_win.workspace_id.and_then(|ws_id| {
                model
                    .niri
                    .workspaces
                    .iter()
                    .find(|w| w.id == ws_id)
                    .map(|w| w.idx)
            });
            let identity = resolve_running_app_identity(
                primary_win,
                wins.len(),
                ws_idx,
                &model.desktop_apps,
                loc,
            );
            let tip = format_gtk4_fallback_tooltip(&identity);
            set_accessible_tooltip(&btn, &tip);

            // Left-click: focus or cycle window in group
            let next_focus_id = if let Some(pos) = wins.iter().position(|w| w.is_focused) {
                wins[(pos + 1) % wins.len()].id
            } else {
                wins[0].id
            };
            let target_close_id = primary_win.id;

            {
                let tx = self.ui_tx.clone();
                btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::FocusWindow(next_focus_id));
                });
            }

            // Middle-click: close window
            {
                let tx = self.ui_tx.clone();
                let mid = gtk4::GestureClick::new();
                mid.set_button(2);
                mid.connect_released(move |_, _, _, _| {
                    let _ = tx.send(UiEvent::CloseWindow(target_close_id));
                });
                btn.add_controller(mid);
            }

            // Right-click: styled Popover (`聚焦窗口` / `关闭窗口`)
            // Downgrade button and window handles to avoid `btn -> GestureClick -> btn` strong cycles.
            {
                let tx = self.ui_tx.clone();
                let btn_weak = btn.downgrade();
                let pop_slot = Rc::clone(active_popover);
                let win_weak = rail_window.downgrade();
                let wins_for_menu = wins.clone();
                let right = gtk4::GestureClick::new();
                right.set_button(3);
                right.connect_released(move |_, _, _, _| {
                    let (Some(btn_ref), Some(win_ref)) = (btn_weak.upgrade(), win_weak.upgrade())
                    else {
                        return;
                    };
                    show_app_dock_context_popover(
                        &btn_ref,
                        &win_ref,
                        &wins_for_menu,
                        target_close_id,
                        loc,
                        &pop_slot,
                        &tx,
                    );
                });
                btn.add_controller(right);
            }

            self.running_apps_box.append(&btn);
        }

        if total_groups > max_visible {
            let overflow = total_groups - max_visible;
            let more_btn = gtk4::Button::with_label(&format!("+{overflow}"));
            more_btn.add_css_class("nd-app-dock-btn");
            more_btn.add_css_class("nd-tabular");
            if horizontal {
                more_btn.set_size_request(-1, dims.cell_dim);
            } else {
                more_btn.set_size_request(dims.cell_dim, dims.cell_dim);
            }
            more_btn.set_cursor_from_name(Some("pointer"));
            let more_tip = match loc {
                UiLocale::ZhCn => format!("还有 {overflow} 个运行中应用 · 点击进入概览"),
                UiLocale::EnUs => format!("{overflow} more running apps · Click for overview"),
            };
            set_accessible_tooltip(&more_btn, &more_tip);
            let tx = self.ui_tx.clone();
            more_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleOverview);
            });
            self.running_apps_box.append(&more_btn);
        }
        true
    }
}

fn show_app_dock_context_popover(
    anchor_btn: &gtk4::Button,
    rail_window: &gtk4::ApplicationWindow,
    wins: &[NiriWindow],
    target_close_id: u64,
    locale: UiLocale,
    slot: &ActiveRailPopoverSlot,
    tx: &UnboundedSender<UiEvent>,
) {
    retire_existing_popover(slot);

    let popover = gtk4::Popover::new();
    popover.set_has_arrow(true);
    popover.set_autohide(true);

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);
    vbox.set_margin_start(6);
    vbox.set_margin_end(6);

    // Use `WeakRef` so child button click closures never pin the popover in a strong cycle.
    let pop_weak = popover.downgrade();

    if wins.len() > 1 {
        for w in wins.iter().take(6) {
            let raw_clean = w
                .title
                .as_deref()
                .map(|s| sanitize_mpris_text(s, 96))
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    w.app_id
                        .as_deref()
                        .map(|s| sanitize_mpris_text(s, 96))
                        .filter(|s| !s.is_empty())
                });
            let is_user_content = raw_clean.is_some();
            let title = raw_clean.unwrap_or_else(|| tr(locale, "窗口", "Window").to_string());
            let wbtn = gtk4::Button::new();
            wbtn.add_css_class("nd-menu-row");
            wbtn.set_cursor_from_name(Some("pointer"));
            let row_lbl = gtk4::Label::new(Some(&format!(
                "{}{}",
                if w.is_focused { "● " } else { "○ " },
                title
            )));
            if is_user_content {
                row_lbl.add_css_class("nd-user-content");
            }
            row_lbl.set_xalign(0.0);
            row_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row_lbl.set_max_width_chars(32);
            wbtn.set_child(Some(&row_lbl));
            wbtn.set_tooltip_text(Some(&title));
            let wid = w.id;
            let pop_w = pop_weak.clone();
            let tx_c = tx.clone();
            wbtn.connect_clicked(move |_| {
                if let Some(p) = pop_w.upgrade() {
                    p.popdown();
                }
                let _ = tx_c.send(UiEvent::FocusWindow(wid));
            });
            vbox.append(&wbtn);
        }
        vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    }

    let focus_btn = gtk4::Button::with_label(tr(locale, "聚焦窗口", "Focus Window"));
    focus_btn.add_css_class("nd-menu-row");
    focus_btn.set_cursor_from_name(Some("pointer"));
    focus_btn.set_tooltip_text(Some(tr(
        locale,
        "切换工作区并聚焦此窗口",
        "Switch workspace and focus this window",
    )));
    {
        let pop_w = pop_weak.clone();
        let tx_c = tx.clone();
        focus_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            let _ = tx_c.send(UiEvent::FocusWindow(target_close_id));
        });
    }
    vbox.append(&focus_btn);

    let close_btn = gtk4::Button::with_label(tr(locale, "关闭窗口", "Close Window"));
    close_btn.add_css_class("nd-menu-row");
    close_btn.add_css_class("destructive");
    close_btn.set_cursor_from_name(Some("pointer"));
    close_btn.set_tooltip_text(Some(tr(
        locale,
        "优雅关闭此窗口",
        "Gracefully close this window",
    )));
    {
        let pop_w = pop_weak;
        let tx_c = tx.clone();
        close_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            let _ = tx_c.send(UiEvent::CloseWindow(target_close_id));
        });
    }
    vbox.append(&close_btn);

    popover.set_child(Some(&vbox));
    present_rail_popover(&popover, anchor_btn, rail_window, slot);
}

fn match_desktop_app<'a>(app_id: &str, apps: &'a [DesktopAppEntry]) -> Option<&'a DesktopAppEntry> {
    let norm = app_id.trim();
    if norm.is_empty() {
        return None;
    }
    let last_seg = norm.rsplit('.').next().unwrap_or(norm);

    apps.iter()
        .find(|a| {
            let stem = a
                .desktop_id
                .strip_suffix(".desktop")
                .unwrap_or(&a.desktop_id);
            stem.eq_ignore_ascii_case(norm)
                || a.startup_wm_class
                    .as_deref()
                    .is_some_and(|wm| wm.eq_ignore_ascii_case(norm))
        })
        .or_else(|| {
            apps.iter().find(|a| {
                let stem = a
                    .desktop_id
                    .strip_suffix(".desktop")
                    .unwrap_or(&a.desktop_id);
                stem.eq_ignore_ascii_case(last_seg)
                    || a.exec_argv
                        .first()
                        .and_then(|bin| Path::new(bin).file_name())
                        .and_then(|s| s.to_str())
                        .is_some_and(|b| {
                            b.eq_ignore_ascii_case(norm) || b.eq_ignore_ascii_case(last_seg)
                        })
            })
        })
}

fn build_app_dock_icon(app_entry: Option<&DesktopAppEntry>, app_id: Option<&str>) -> gtk4::Image {
    if let Some(entry) = app_entry
        && let Some(ref ic) = entry.icon
    {
        // Fast path: treat explicit absolute/URI paths directly without calling blocking `is_file()`
        // on the GTK main thread (which can stall on hung FUSE/NFS mounts).
        if ic.starts_with('/') {
            return gtk4::Image::from_file(ic);
        }
        return gtk4::Image::from_icon_name(ic);
    }
    if let Some(aid) = app_id
        && let Some(display) = gdk4::Display::default()
    {
        let theme = gtk4::IconTheme::for_display(&display);
        if theme.has_icon(aid) {
            return gtk4::Image::from_icon_name(aid);
        }
        let low = aid.to_ascii_lowercase();
        if theme.has_icon(&low) {
            return gtk4::Image::from_icon_name(&low);
        }
    }
    gtk4::Image::from_icon_name("application-x-executable-symbolic")
}
