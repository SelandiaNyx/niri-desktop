//! Shared reactive state, countdown timers, and inhibitor probing for `PowerOverlaySurface`.
//!
//! # Responsibilities
//! - Owns [`PowerShared`] and countdown/confirmation state transitions (`trigger_or_confirm`,
//!   `execute_entry`, `cancel_confirmation`, `move_selection`).
//! - Uses weak `Rc::downgrade(self)` captures inside BOTH countdown and logout-disarm GLib timers
//!   as well as off-thread `systemd-inhibit` probing so dropped overlays never leak or fire stale
//!   updates.
//! - Formats localized countdown prompts ([`format_countdown_prompt`]).
//!
//! # Non-Responsibilities
//! - Does NOT construct GTK widgets (`ui_build.rs`) or parse `/proc/uptime` / `systemd-inhibit`
//!   (`inhibitors.rs`).

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;
use crate::surfaces::mpris_shared::{sanitize_mpris_text, set_user_content_class};

use super::inhibitors::{
    CountdownState, CountdownTick, PROC_UPTIME_PATH, PowerInhibitor, fetch_inhibitors_bounded,
    format_inhibitor_banner, format_uptime_localized, parse_proc_uptime_secs,
    trigger_uefi_firmware_reboot,
};
use super::{DESTRUCTIVE_COUNTDOWN_SECS, LOGOUT_DISARM_SECS, MAX_CARDS, PowerEntry, UEFI_CARD_IDX};

/// Hard byte ceiling for reading `/proc/uptime` (real Linux output is ~25 bytes).
const MAX_PROC_UPTIME_BYTES: u64 = 256;

/// Maximum Unicode scalars kept per untrusted `systemd-inhibit` field (`who` / `comm` / `why`).
const MAX_INHIBITOR_FIELD_CHARS: usize = 64;

/// Maximum Unicode scalars rendered in the combined inhibitor warning detail label.
const MAX_INHIBITOR_DETAIL_CHARS: usize = 160;

/// Read `/proc/uptime` with a strict byte cap without `O_NOFOLLOW` so procfs virtual files
/// (which report zero size and may traverse kernel-managed links) work safely without unbounded
/// heap allocation.
pub(super) fn read_proc_uptime_bounded(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut raw = Vec::with_capacity(64);
    file.take(MAX_PROC_UPTIME_BYTES).read_to_end(&mut raw).ok()?;
    String::from_utf8(raw).ok()
}

/// Shared widget and reactive state bundle for closures inside `PowerOverlaySurface`.
pub(super) struct PowerShared {
    pub(super) cards: [gtk4::Button; MAX_CARDS],
    pub(super) card_badges: [gtk4::Label; MAX_CARDS],
    pub(super) card_titles: [gtk4::Label; MAX_CARDS],
    pub(super) uptime_badge: gtk4::Label,
    pub(super) inhibitor_banner: gtk4::Box,
    pub(super) inhibitor_prefix: gtk4::Label,
    pub(super) inhibitor_detail: gtk4::Label,
    pub(super) confirm_bar: gtk4::Box,
    pub(super) confirm_label: gtk4::Label,
    pub(super) confirm_progress: gtk4::LevelBar,
    pub(super) cancel_btn: gtk4::Button,
    pub(super) status_hint: gtk4::Label,
    pub(super) selected_idx: Cell<usize>,
    pub(super) confirming_entry: Cell<Option<PowerEntry>>,
    pub(super) countdown_state: Cell<Option<CountdownState>>,
    pub(super) confirm_timer: RefCell<Option<glib::SourceId>>,
    pub(super) inhibitors: RefCell<Vec<PowerInhibitor>>,
    pub(super) inhibitor_gen: Cell<u64>,
    pub(super) uptime_secs: Cell<Option<u64>>,
    pub(super) uefi_available: Cell<bool>,
    pub(super) locale: Cell<UiLocale>,
    pub(super) ephemeral: bool,
    pub(super) ui_tx: UnboundedSender<UiEvent>,
}

impl PowerShared {
    pub(super) fn visible_count(&self) -> usize {
        if self.uefi_available.get() {
            MAX_CARDS
        } else {
            UEFI_CARD_IDX
        }
    }

    pub(super) fn cancel_timer(&self) {
        if let Some(src) = self.confirm_timer.borrow_mut().take() {
            src.remove();
        }
        self.countdown_state.set(None);
    }

    pub(super) fn cancel_confirmation(&self) {
        self.cancel_timer();
        self.confirming_entry.set(None);
        self.sync_visuals();
    }

    pub(super) fn sync_uptime(&self) {
        let loc = self.locale.get();
        if let Some(secs) = self.uptime_secs.get() {
            self.uptime_badge
                .set_text(&format_uptime_localized(secs, loc));
            self.uptime_badge.set_visible(true);
        } else {
            self.uptime_badge.set_text("");
            self.uptime_badge.set_visible(false);
        }
    }

    pub(super) fn sync_inhibitors(&self) {
        let loc = self.locale.get();
        let list = self.inhibitors.borrow();
        if list.is_empty() {
            self.inhibitor_banner.set_visible(false);
            self.inhibitor_prefix.set_text("");
            self.inhibitor_detail.set_text("");
            set_user_content_class(&self.inhibitor_detail, false);
            return;
        }
        // Sanitize untrusted D-Bus `systemd-inhibit` strings (17-char Bidi/BOM/ZWSP + C0/C1
        // controls + whitespace collapsing + length cap) so spoofing controls cannot poison the
        // Power Overlay banner, and empty fields fall back cleanly (`who` -> `comm`, omit `why`).
        let clean_list: Vec<PowerInhibitor> = list
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                if idx < 3 {
                    PowerInhibitor {
                        who: sanitize_mpris_text(&item.who, MAX_INHIBITOR_FIELD_CHARS),
                        comm: sanitize_mpris_text(&item.comm, MAX_INHIBITOR_FIELD_CHARS),
                        what: item.what.clone(),
                        why: sanitize_mpris_text(&item.why, MAX_INHIBITOR_FIELD_CHARS),
                        mode: item.mode.clone(),
                    }
                } else {
                    item.clone()
                }
            })
            .collect();
        let (prefix, raw_detail) = format_inhibitor_banner(&clean_list, loc);
        let detail = sanitize_mpris_text(&raw_detail, MAX_INHIBITOR_DETAIL_CHARS);
        let has_visible_detail =
            !detail.is_empty() && !detail.chars().all(|c| c == ',' || c == ' ');
        set_user_content_class(&self.inhibitor_detail, has_visible_detail);
        self.inhibitor_prefix.set_text(&prefix);
        self.inhibitor_detail.set_text(if has_visible_detail {
            &detail
        } else {
            tr(loc, "未知进程", "Unknown process")
        });
        self.inhibitor_banner.set_visible(true);
    }

    pub(super) fn sync_visuals(&self) {
        let loc = self.locale.get();
        let uefi = self.uefi_available.get();
        let count = self.visible_count();
        let sel = self.selected_idx.get().min(count.saturating_sub(1));
        self.selected_idx.set(sel);
        let confirming = self
            .confirming_entry
            .get()
            .filter(|e| uefi || !matches!(e, PowerEntry::UefiFirmware));
        let countdown = self.countdown_state.get();

        for (i, card) in self.cards.iter().enumerate() {
            let entry = PowerEntry::ALL[i];
            let visible = uefi || !matches!(entry, PowerEntry::UefiFirmware);
            card.set_visible(visible);
            if i == sel && visible {
                card.add_css_class("selected");
            } else {
                card.remove_css_class("selected");
            }
            if confirming == Some(entry) && visible {
                card.add_css_class("confirming");
                card.add_css_class("nd-action-danger");
            } else {
                card.remove_css_class("confirming");
                card.remove_css_class("nd-action-danger");
            }
        }

        if let Some(entry) = confirming {
            let num = entry.index() + 1;
            if entry.uses_countdown() {
                let state =
                    countdown.unwrap_or_else(|| CountdownState::new(DESTRUCTIVE_COUNTDOWN_SECS));
                self.confirm_label
                    .set_text(&format_countdown_prompt(entry, state.remaining_secs(), loc));
                self.confirm_progress.set_value(state.fraction());
                self.confirm_progress.set_visible(true);
            } else {
                let txt = match loc {
                    UiLocale::ZhCn => format!("请再次按 {num} 或 Enter 确认{}", entry.title(loc)),
                    UiLocale::EnUs => format!(
                        "Press {num} / [{}] or Enter again to confirm {}",
                        entry.key_badge(),
                        entry.title(loc)
                    ),
                };
                self.confirm_label.set_text(&txt);
                self.confirm_progress.set_visible(false);
            }
            self.confirm_bar.set_visible(true);
            self.status_hint.set_visible(false);
        } else {
            self.confirm_bar.set_visible(false);
            self.confirm_progress.set_visible(false);
            self.status_hint.remove_css_class("error");
            self.status_hint.set_visible(true);
            let hint_txt = if uefi {
                tr(
                    loc,
                    "方向键或数字键 1-6 选择 · Enter 确认 · Esc 取消",
                    "Keys 1–6 or L Lock · S Suspend · E Log Out · R Reboot · P Power Off · U UEFI · Esc Cancel",
                )
            } else {
                tr(
                    loc,
                    "方向键或数字键 1-5 选择 · Enter 确认 · Esc 取消",
                    "Keys 1–5 or L Lock · S Suspend · E Log Out · R Reboot · P Power Off · Esc Cancel",
                )
            };
            self.status_hint.set_text(hint_txt);
        }
    }

    pub(super) fn execute_entry(&self, entry: PowerEntry) {
        self.cancel_timer();
        self.confirming_entry.set(None);
        // Bump generation so any in-flight inhibitor probe finishes silently after close.
        self.inhibitor_gen
            .set(self.inhibitor_gen.get().wrapping_add(1));
        let _ = self.ui_tx.send(UiEvent::Surface {
            surface: ShellSurface::PowerMenu,
            action: SurfaceAction::Close,
        });
        match entry {
            PowerEntry::Standard(kind) => {
                let _ = self.ui_tx.send(UiEvent::ExecutePowerAction(kind));
            }
            PowerEntry::UefiFirmware => {
                if self.ephemeral {
                    tracing::info!("ephemeral mode: skipping UEFI firmware setup reboot");
                    return;
                }
                gio::spawn_blocking(|| {
                    if let Err(err) = trigger_uefi_firmware_reboot() {
                        tracing::warn!(error = %err, "failed to reboot into UEFI firmware setup");
                    }
                });
            }
        }
    }

    pub(super) fn trigger_or_confirm(self: &Rc<Self>, entry: PowerEntry) {
        let already_armed = self.confirming_entry.get() == Some(entry);
        self.cancel_timer();

        if !entry.requires_confirmation() || already_armed {
            self.execute_entry(entry);
            return;
        }

        self.confirming_entry.set(Some(entry));
        if entry.uses_countdown() {
            let state = CountdownState::new(DESTRUCTIVE_COUNTDOWN_SECS);
            self.countdown_state.set(Some(state));
            self.sync_visuals();

            let shared_weak = Rc::downgrade(self);
            let src = glib::timeout_add_local(Duration::from_secs(1), move || {
                let Some(shared_c) = shared_weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                // Guard against stale callbacks if state changed externally.
                if shared_c.confirming_entry.get() != Some(entry) {
                    *shared_c.confirm_timer.borrow_mut() = None;
                    shared_c.countdown_state.set(None);
                    return glib::ControlFlow::Break;
                }
                let Some(mut st) = shared_c.countdown_state.get() else {
                    *shared_c.confirm_timer.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                };
                match st.tick() {
                    CountdownTick::Running { .. } => {
                        shared_c.countdown_state.set(Some(st));
                        shared_c.sync_visuals();
                        glib::ControlFlow::Continue
                    }
                    CountdownTick::Complete => {
                        *shared_c.confirm_timer.borrow_mut() = None;
                        shared_c.countdown_state.set(None);
                        shared_c.execute_entry(entry);
                        glib::ControlFlow::Break
                    }
                }
            });
            *self.confirm_timer.borrow_mut() = Some(src);
        } else {
            self.countdown_state.set(None);
            self.sync_visuals();

            let shared_weak = Rc::downgrade(self);
            let src = glib::timeout_add_local_once(
                Duration::from_secs(LOGOUT_DISARM_SECS),
                move || {
                    let Some(shared_c) = shared_weak.upgrade() else {
                        return;
                    };
                    *shared_c.confirm_timer.borrow_mut() = None;
                    if shared_c.confirming_entry.get() == Some(entry) {
                        shared_c.confirming_entry.set(None);
                        shared_c.sync_visuals();
                    }
                },
            );
            *self.confirm_timer.borrow_mut() = Some(src);
        }
    }

    pub(super) fn move_selection(&self, delta: isize) -> usize {
        self.cancel_timer();
        let count = self.visible_count() as isize;
        let cur = self.selected_idx.get() as isize;
        let next = (cur + delta).rem_euclid(count) as usize;
        self.selected_idx.set(next);
        self.confirming_entry.set(None);
        self.sync_visuals();
        next
    }

    pub(super) fn refresh_uptime(&self) {
        let parsed = read_proc_uptime_bounded(Path::new(PROC_UPTIME_PATH))
            .and_then(|raw| parse_proc_uptime_secs(&raw));
        self.uptime_secs.set(parsed);
        self.sync_uptime();
    }

    pub(super) fn spawn_inhibitor_probe(self: &Rc<Self>) {
        let next_gen = self.inhibitor_gen.get().wrapping_add(1);
        self.inhibitor_gen.set(next_gen);
        self.inhibitors.borrow_mut().clear();
        self.sync_inhibitors();

        if self.ephemeral {
            return;
        }

        let shared_weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let blockers = gio::spawn_blocking(fetch_inhibitors_bounded)
                .await
                .unwrap_or_default();
            let Some(shared) = shared_weak.upgrade() else {
                return;
            };
            if shared.inhibitor_gen.get() != next_gen {
                return;
            }
            *shared.inhibitors.borrow_mut() = blockers;
            shared.sync_inhibitors();
        });
    }
}

pub(super) fn format_countdown_prompt(
    entry: PowerEntry,
    remaining_secs: u8,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "将于 {remaining_secs} 秒后执行{} · 再次确认立即执行",
            entry.title(locale)
        ),
        UiLocale::EnUs => format!(
            "{} in {remaining_secs}s · press again to run now",
            entry.title(locale)
        ),
    }
}
