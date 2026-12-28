//! `Omni-Ray` synthetic keyboard/scroll handlers, shortcut helpers, and item activation dispatch.
//!
//! - **Responsibilities**: Maps `Ctrl+1..4`, progressive `Esc`, `Enter`/`Alt+Enter`, navigation
//!   keys, scroll dispatch, and `activate_omni_item` routing across all `OmniItem` variants.
//! - **Explicitly does NOT touch**: GTK window construction (`mod.rs`) or result list building (`preview_and_state/`).

use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::GpuLaunchMode;
use tokio::sync::mpsc::UnboundedSender;

use super::list_rendering::OmniPreviewCtx;
use super::power_modes::open_path_detached;
use super::query_engine::{OmniItem, PowerPrefix};
use super::sanitize::sanitize_single_line;
use super::OmniRaySurface;
use crate::state::{OmniMode, ShellModel, UiEvent};

impl OmniRaySurface {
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
        if let Some(next) = resolve_clamped_scroll_target(
            adj.value() - dy,
            adj.lower(),
            adj.upper(),
            adj.page_size(),
        ) {
            adj.set_value(next);
        }
    }
}

pub(super) const fn icon_for_mode(mode: OmniMode, prefix: PowerPrefix) -> &'static str {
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

/// Clamp a scroll adjustment target safely when all bounds and the target are finite.
/// Returns `None` instead of panicking or overwriting `adj.value()` on `NaN`/`±Inf` bounds.
pub(super) fn resolve_clamped_scroll_target(
    target: f64,
    lower: f64,
    upper: f64,
    page_size: f64,
) -> Option<f64> {
    if !target.is_finite() || !lower.is_finite() || !upper.is_finite() || !page_size.is_finite() {
        return None;
    }
    let max_v = (upper - page_size).max(lower);
    if !max_v.is_finite() || max_v < lower {
        return None;
    }
    Some(target.clamp(lower, max_v))
}

pub(super) fn select_listbox_index(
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
        let lower = adj.lower();
        let upper = adj.upper();
        let page = adj.page_size();
        if let Some(bounds) = row.compute_bounds(listbox) {
            let top = f64::from(bounds.y());
            let bottom = top + f64::from(bounds.height());
            let val = adj.value();
            if !top.is_finite() || !bottom.is_finite() || !val.is_finite() || !page.is_finite() {
                return;
            }
            if top < val {
                if let Some(next) = resolve_clamped_scroll_target(top, lower, upper, page) {
                    adj.set_value(next);
                }
            } else if bottom > val + page
                && page > 0.0
                && let Some(next) =
                    resolve_clamped_scroll_target(bottom - page + 6.0, lower, upper, page)
            {
                adj.set_value(next);
            }
        }
    }
}

pub(super) fn step_listbox_selection(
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

pub(super) fn should_activate_row_on_single_click(item: &OmniItem) -> bool {
    matches!(
        item,
        OmniItem::OsAction(_, _) | OmniItem::StudioSetting(_) | OmniItem::Emoji(_)
    )
}

pub(super) fn should_debounce_preview(item: Option<&OmniItem>) -> bool {
    matches!(item, Some(OmniItem::Clipboard(_)))
}

pub(super) fn activate_omni_item(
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
                let clean_name = sanitize_single_line(&file.name);
                let label = match locale {
                    UiLocale::ZhCn => format!("已复制路径 {clean_name}"),
                    UiLocale::EnUs => format!("Copied path {clean_name}"),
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
            if let Some(target) = proc.target {
                (ctx.on_process_signal)(target, proc.name.clone(), secondary_modifier);
            }
        }
    }
}

pub(super) fn collect_focusable_buttons(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Button> {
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

