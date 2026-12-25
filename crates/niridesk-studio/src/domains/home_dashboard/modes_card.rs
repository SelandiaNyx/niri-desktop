//! Home Submodule — 1-Click Desktop Scene Modes Card (`"home-modes"`).
//!
//! - **Owns**:
//!   - Sleek 4-pill scene switcher (`Focus / Gaming / Presentation / Eco`) powered by
//!     [`niridesk_sys::desktop_modes`].
//!   - Active-mode indicator badge and 1-click **"Restore Previous / 恢复先前状态"** Undo button.
//!   - Pure single-language (`zh_CN` / `en_US`) status/toast formatters and unit tests.
//! - **Does NOT own**:
//!   - Machine overview (`hero_overview/`), health/pacnew strips (`auto_fixes/`), or
//!     quick-control tiles / launchpad (`quick_tiles.rs`).
//!   - Privileged `/etc` writes or `sudo` operations (100% user-space IPC + atomic state files).
//! - **Fault-isolation & safety boundaries**:
//!   - Disabled cleanly in `runtime.read_only_mode` (including `--self-test`).
//!   - Captures `glib::WeakRef` handles inside `render_state` so signal closures on the mode pills
//!     and Undo button never form strong GTK widget reference cycles.
//!   - Loads the persisted snapshot asynchronously via `tokio::task::spawn_blocking` inside
//!     `DomainCoordinator::spawn_scoped` (zero main-thread blocking I/O), guarded by a monotonic
//!     `state_gen` counter so stale reads cannot overwrite user-initiated transitions.
//!   - Shared in-flight `Cell<bool>` guard prevents racing double-clicks while IPC transitions run
//!     asynchronously; external error payloads are sanitized before display in toasts.
//!   - Corrupt or missing snapshot files safely render as Default (no active scene).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::desktop_modes::{
    DesktopModeOutcome, DesktopModeProfile, apply_desktop_mode, load_desktop_mode_snapshot,
    restore_previous_desktop_mode,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, configure_ellipsize, safe_icon,
    set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Format the active-mode status badge in strict single-language copy.
pub fn format_active_mode_badge(active: Option<DesktopModeProfile>, loc: UiLocale) -> String {
    match (active, loc) {
        (Some(m), UiLocale::ZhCn) => format!("当前：{}", m.title(loc)),
        (Some(m), UiLocale::EnUs) => format!("Active: {}", m.title(loc)),
        (None, UiLocale::ZhCn) => "日常状态".to_string(),
        (None, UiLocale::EnUs) => "Default".to_string(),
    }
}

/// Format the Adwaita toast emitted when applying a mode succeeds.
pub fn format_mode_applied_toast(
    mode: DesktopModeProfile,
    outcome: &DesktopModeOutcome,
    loc: UiLocale,
) -> String {
    let title = mode.title(loc);
    if outcome.daemon_online {
        match loc {
            UiLocale::ZhCn => format!("已切换为{title}，可随时一键恢复先前状态。"),
            UiLocale::EnUs => format!("Switched to {title}. Use Restore Previous to undo."),
        }
    } else {
        match loc {
            UiLocale::ZhCn => format!("已保存{title}（桌面守护离线，已同步本地状态）。"),
            UiLocale::EnUs => format!("{title} saved (shell offline; local state synced)."),
        }
    }
}

/// Format the Adwaita toast emitted when restoring the pre-mode snapshot succeeds.
pub fn format_mode_restored_toast(outcome: &DesktopModeOutcome, loc: UiLocale) -> String {
    if outcome.daemon_online {
        tr(loc, "已恢复切换前的桌面状态。", "Previous desktop state restored.").to_string()
    } else {
        tr(
            loc,
            "已恢复本地设置（桌面守护离线）。",
            "Previous local settings restored (shell offline).",
        )
        .to_string()
    }
}

/// Maximum displayed Unicode scalar count (including trailing `'…'`) for error toast payloads.
const MODE_ERROR_MAX_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi overrides/isolates/marks, zero-width formatters, and BOM.
const fn is_bidi_or_format_char(ch: char) -> bool {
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

/// Sanitize untrusted error text for single-line toast display: collapse whitespace (including
/// `\r`/`\n`/`\t`) BEFORE filtering `is_control()`, strip Bidi/format/control chars, and cap to
/// `max_chars` Unicode scalar values ending with `'…'` (trimming trailing space before `'…'`).
fn sanitize_mode_error_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut out_len, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if out_len > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_or_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }
    if truncated {
        if max_chars == 1 {
            out.clear();
        } else {
            while out_len >= max_chars && out.pop().is_some() {
                out_len -= 1;
            }
            while out.ends_with(' ') {
                out.pop();
            }
        }
        out.push('…');
    }
    out
}

/// Format an error toast in strict single-language copy with sanitized external error text.
pub fn format_mode_error_toast(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_mode_error_text(err, MODE_ERROR_MAX_CHARS);
    match (loc, safe.is_empty()) {
        (UiLocale::ZhCn, true) => "切换场景模式失败：未知错误".to_string(),
        (UiLocale::ZhCn, false) => format!("切换场景模式失败：{safe}"),
        (UiLocale::EnUs, true) => "Failed changing scene mode: unknown error".to_string(),
        (UiLocale::EnUs, false) => format!("Failed changing scene mode: {safe}"),
    }
}

/// Build the `"home-modes"` Quick Scene Modes card for Studio's Home dashboard.
pub(super) fn build_desktop_modes_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "一键场景模式", "Quick Scene Modes"),
        Some(tr(
            loc,
            "按使用场景一键联动勿扰、护眼暖光、防休眠、性能档位与侧栏，并支持随时恢复先前状态。",
            "Switch DND, Night Light, idle inhibit, power profile, and rail together in one click with instant undo.",
        )),
    );
    card.add_css_class("nd-home-modes-card");

    let active_mode: Rc<RefCell<Option<DesktopModeProfile>>> = Rc::new(RefCell::new(None));
    let busy = Rc::new(Cell::new(false));
    let state_gen = Rc::new(Cell::new(0_u64));
    let ro = runtime.read_only_mode;

    let status_badge = gtk4::Label::new(None);
    status_badge.set_valign(gtk4::Align::Center);
    actions.append(&status_badge);

    let undo_btn = gtk4::Button::with_label(tr(loc, "恢复先前状态", "Restore Previous"));
    undo_btn.add_css_class("nd-pill-btn");
    undo_btn.set_valign(gtk4::Align::Center);
    undo_btn.set_tooltip_text(Some(if ro {
        tr(loc, "只读预览模式", "Read-only preview")
    } else {
        tr(
            loc,
            "撤销场景模式，按快照精确恢复切换前的各项开关",
            "Undo the active scene and restore every saved toggle from snapshot",
        )
    }));
    set_pointer(&undo_btn);
    actions.append(&undo_btn);

    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    grid.add_css_class("nd-home-modes-grid");

    let mut pill_buttons: Vec<(DesktopModeProfile, gtk4::Button)> =
        Vec::with_capacity(DesktopModeProfile::ALL.len());

    for (idx, mode) in DesktopModeProfile::ALL.iter().copied().enumerate() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.set_halign(gtk4::Align::Center);
        row.set_valign(gtk4::Align::Center);

        let icon = safe_icon(Some(mode.icon_name()), mode.icon_fallback());
        icon.set_pixel_size(16);
        icon.add_css_class("nd-quick-tile-icon");
        icon.set_valign(gtk4::Align::Center);

        let title = gtk4::Label::new(Some(mode.title(loc)));
        title.add_css_class("nd-row-title");
        title.set_valign(gtk4::Align::Center);
        configure_ellipsize(&title, 16);

        row.append(&icon);
        row.append(&title);

        let btn = gtk4::Button::builder().child(&row).build();
        btn.add_css_class("nd-tile");
        btn.set_hexpand(true);
        btn.set_tooltip_text(Some(if ro {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            mode.description(loc)
        }));
        btn.update_property(&[gtk4::accessible::Property::Label(mode.title(loc))]);
        set_pointer(&btn);

        grid.attach(&btn, idx as i32, 0, 1, 1);
        pill_buttons.push((mode, btn));
    }
    body.append(&grid);

    // Downgrade all widgets inside `render_state` so button signal closures never create
    // strong GTK self-reference cycles (`btn -> clicked closure -> render_state -> btn`).
    let pills_w: Vec<(DesktopModeProfile, glib::WeakRef<gtk4::Button>)> = pill_buttons
        .iter()
        .map(|(mode, btn)| (*mode, btn.downgrade()))
        .collect();
    let render_state = {
        let badge_w = status_badge.downgrade();
        let undo_w = undo_btn.downgrade();
        let active = Rc::clone(&active_mode);
        let busy_c = Rc::clone(&busy);
        Rc::new(move || {
            let cur = *active.borrow();
            let is_busy = busy_c.get();
            if let Some(badge) = badge_w.upgrade() {
                set_badge_state(
                    &badge,
                    if cur.is_some() {
                        BadgeKind::Accent
                    } else {
                        BadgeKind::Neutral
                    },
                    &format_active_mode_badge(cur, loc),
                );
            }
            if let Some(undo) = undo_w.upgrade() {
                undo.set_sensitive(!ro && !is_busy && cur.is_some());
            }
            for (mode, btn_w) in &pills_w {
                if let Some(btn) = btn_w.upgrade() {
                    if cur == Some(*mode) {
                        btn.add_css_class("active");
                    } else {
                        btn.remove_css_class("active");
                    }
                    btn.set_sensitive(!ro && !is_busy);
                }
            }
        })
    };

    render_state();

    if !ro {
        // Hydrate the saved snapshot off the GTK main thread so card build never blocks on disk I/O.
        let init_gen = state_gen.get();
        let state_gen_init = Rc::clone(&state_gen);
        let active_init = Rc::clone(&active_mode);
        let busy_init = Rc::clone(&busy);
        let render_init = Rc::clone(&render_state);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(|| {
                    load_desktop_mode_snapshot().map(|s| s.active_mode)
                })
                .await
                .ok()
                .flatten()
            },
            move |loaded| {
                if state_gen_init.get() == init_gen && !busy_init.get() && loaded.is_some() {
                    *active_init.borrow_mut() = loaded;
                    render_init();
                }
            },
        );

        // Wire the 4 mode pills asynchronously through Tokio + GLib main thread.
        for (mode, btn) in &pill_buttons {
            let mode = *mode;
            let rt = runtime.clone();
            let coord_c = coord.clone();
            let active_c = Rc::clone(&active_mode);
            let busy_c = Rc::clone(&busy);
            let state_gen_c = Rc::clone(&state_gen);
            let render_c = Rc::clone(&render_state);
            btn.connect_clicked(move |_| {
                if busy_c.get() {
                    return;
                }
                busy_c.set(true);
                state_gen_c.set(state_gen_c.get().wrapping_add(1));
                render_c();
                let sock = rt.socket_path.clone();
                let active_done = Rc::clone(&active_c);
                let busy_done = Rc::clone(&busy_c);
                let render_done = Rc::clone(&render_c);
                let coord_done = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt,
                    async move { apply_desktop_mode(&sock, mode).await },
                    move |res| {
                        busy_done.set(false);
                        match res {
                            Ok(outcome) => {
                                *active_done.borrow_mut() = outcome.active_mode;
                                render_done();
                                coord_done.toast(&format_mode_applied_toast(mode, &outcome, loc));
                            }
                            Err(err) => {
                                render_done();
                                coord_done.toast(&format_mode_error_toast(&err, loc));
                            }
                        }
                    },
                );
            });
        }

        // Wire the 1-click Undo ("Restore Previous") button.
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let active_c = Rc::clone(&active_mode);
        let busy_c = Rc::clone(&busy);
        let state_gen_c = Rc::clone(&state_gen);
        let render_c = Rc::clone(&render_state);
        undo_btn.connect_clicked(move |_| {
            if busy_c.get() {
                return;
            }
            busy_c.set(true);
            state_gen_c.set(state_gen_c.get().wrapping_add(1));
            render_c();
            let sock = rt.socket_path.clone();
            let active_done = Rc::clone(&active_c);
            let busy_done = Rc::clone(&busy_c);
            let render_done = Rc::clone(&render_c);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { restore_previous_desktop_mode(&sock).await },
                move |res| {
                    busy_done.set(false);
                    match res {
                        Ok(outcome) => {
                            *active_done.borrow_mut() = outcome.active_mode;
                            render_done();
                            coord_done.toast(&format_mode_restored_toast(&outcome, loc));
                        }
                        Err(err) => {
                            render_done();
                            coord_done.toast(&format_mode_error_toast(&err, loc));
                        }
                    }
                },
            );
        });
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn modes_card_error_and_badge_copy_distinguish_active_and_default() {
        let mut slugs = std::collections::HashSet::new();
        for mode in DesktopModeProfile::ALL {
            assert!(slugs.insert(mode.as_slug()));
        }
        assert_eq!(slugs.len(), 4);

        for loc in UiLocale::ALL {
            let def_badge = format_active_mode_badge(None, loc);
            let act_badge = format_active_mode_badge(Some(DesktopModeProfile::Gaming), loc);
            assert_ne!(def_badge, act_badge);
            let err_msg = format_mode_error_toast(
                tr(loc, "连接超时", "timeout"),
                loc,
            );
            validate_single_language_copy(loc, &err_msg).unwrap();
        }
    }

    #[test]
    fn modes_card_error_toast_sanitizes_bidi_controls_and_empty_payload() {
        let hostile = "  \tio\r\n\0\x07\u{202E}err\u{2066}\u{FEFF}\u{200B}  ";
        assert_eq!(sanitize_mode_error_text(hostile, 64), "io err");
        assert_eq!(
            format_mode_error_toast("\u{202E}\u{FEFF}\0\r\n ", UiLocale::ZhCn),
            "切换场景模式失败：未知错误"
        );
        assert_eq!(
            format_mode_error_toast("\u{202E}\u{FEFF}\0\r\n ", UiLocale::EnUs),
            "Failed changing scene mode: unknown error"
        );
        let long_err = "x".repeat(MODE_ERROR_MAX_CHARS + 20);
        let bounded = sanitize_mode_error_text(&long_err, MODE_ERROR_MAX_CHARS);
        assert_eq!(bounded.chars().count(), MODE_ERROR_MAX_CHARS);
        assert!(bounded.ends_with('…'));
        assert_eq!(sanitize_mode_error_text("你好 世界", 4), "你好…");
    }

    #[test]
    fn modes_card_copy_passes_strict_single_language_audit() {
        let online_out = DesktopModeOutcome {
            active_mode: Some(DesktopModeProfile::Focus),
            snapshot: None,
            applied_requests: 2,
            daemon_online: true,
            warnings: Vec::new(),
        };
        let offline_out = DesktopModeOutcome {
            active_mode: None,
            snapshot: None,
            applied_requests: 0,
            daemon_online: false,
            warnings: Vec::new(),
        };

        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "一键场景模式", "Quick Scene Modes").to_string(),
                tr(
                    loc,
                    "按使用场景一键联动勿扰、护眼暖光、防休眠、性能档位与侧栏，并支持随时恢复先前状态。",
                    "Switch DND, Night Light, idle inhibit, power profile, and rail together in one click with instant undo.",
                )
                .to_string(),
                tr(loc, "恢复先前状态", "Restore Previous").to_string(),
                tr(loc, "只读预览模式", "Read-only preview").to_string(),
                tr(
                    loc,
                    "撤销场景模式，按快照精确恢复切换前的各项开关",
                    "Undo the active scene and restore every saved toggle from snapshot",
                )
                .to_string(),
                format_active_mode_badge(None, loc),
                format_mode_restored_toast(&online_out, loc),
                format_mode_restored_toast(&offline_out, loc),
            ] {
                validate_single_language_copy(loc, &s)
                    .unwrap_or_else(|e| panic!("modes copy {s:?} ({loc}) -> {e}"));
            }

            for mode in DesktopModeProfile::ALL {
                for s in [
                    mode.title(loc).to_string(),
                    mode.description(loc).to_string(),
                    format_active_mode_badge(Some(mode), loc),
                    format_mode_applied_toast(mode, &online_out, loc),
                    format_mode_applied_toast(mode, &offline_out, loc),
                ] {
                    validate_single_language_copy(loc, &s)
                        .unwrap_or_else(|e| panic!("mode {mode:?} copy {s:?} ({loc}) -> {e}"));
                }
            }
        }
    }
}
