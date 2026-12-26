//! Background probing, Apply, and Reset action wiring for `"appearance-terminal"`.
//!
//! - **What this file owns**: `wire_probe_trigger`, `wire_apply_action`, `wire_reset_action`, and
//!   pure helpers for target resolution and localized toast messages.
//! - **Does NOT own**: Card layout scaffolding (`mod.rs`), preview/widget sync (`preview_sync.rs`),
//!   or tile snapshot rendering (`../snapshot_and_tiles.rs`).
//! - **Safety boundaries**: Breaks `refresh_hook` reference cycle inside `card.connect_destroy`;
//!   gates Apply/Reset on `runtime.read_only_mode` and `busy`; confirms override resets via
//!   `confirm_action` without deleting personal main configs; runs blocking ops off the GTK thread.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    TerminalKind, TerminalStudioPrefs, TerminalStudioState, apply_terminal_studio_prefs,
    probe_font_catalog, probe_terminal_studio_state, reset_terminal_overrides,
};

use super::super::preview_and_helpers::{ProbedTerminalBundle, RefreshHook};
use super::super::snapshot_and_tiles::{TerminalSnapshotCtx, apply_terminal_probe_snapshot};
use crate::domains::{DomainCoordinator, confirm_action};
use crate::runtime::StudioRuntime;

/// Resolve override-capable terminals to reset, falling back to the standard 4-terminal set.
pub(super) fn resolve_reset_targets(state: Option<&TerminalStudioState>) -> Vec<TerminalKind> {
    state
        .map(|s| {
            s.terminals
                .iter()
                .filter(|t| t.supports_overrides)
                .map(|t| t.kind)
                .collect()
        })
        .unwrap_or_else(|| {
            vec![
                TerminalKind::Alacritty,
                TerminalKind::Foot,
                TerminalKind::Kitty,
                TerminalKind::Ghostty,
            ]
        })
}

/// Format localized toast feedback after applying terminal preferences.
pub(super) fn format_apply_outcome_toast(loc: UiLocale, applied: &[TerminalKind]) -> String {
    if applied.is_empty() {
        return tr(
            loc,
            "已保存终端偏好（未检测到支持覆盖写入的已安装终端）。",
            "Saved terminal preferences (no override-capable terminals installed).",
        )
        .to_string();
    }
    let joined = applied
        .iter()
        .map(|k| k.display_name())
        .collect::<Vec<_>>()
        .join(", ");
    match loc {
        UiLocale::ZhCn => format!("已写入终端覆盖配置（{joined}）。"),
        UiLocale::EnUs => format!("Applied terminal overrides ({joined})."),
    }
}

/// Maximum visible Unicode scalar values kept in sanitized terminal error toasts.
const MAX_TERMINAL_ERROR_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi overrides, isolates, and marks that can spoof visual order.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted backend error text in a single bounded pass: collapses whitespace (including
/// `\r`/`\n`/`\t`) before stripping controls/Bidi markers, reserves 1 slot for `'…'`, and trims
/// trailing spaces before `'…'`.
pub(in crate::domains::appearance::terminal_studio) fn sanitize_terminal_error(
    raw: &str,
    max_chars: usize,
) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for c in raw.chars() {
        // Collapse CR/LF/TAB before is_control() because Rust marks them as control chars.
        if c.is_whitespace() {
            if out_chars > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let needed = 1 + usize::from(pending_space);
        if out_chars + needed > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_chars += 1;
            pending_space = false;
        }
        out.push(c);
        out_chars += 1;
    }

    if !truncated {
        return out;
    }
    let keep = max_chars.saturating_sub(1);
    while out_chars > keep && out.pop().is_some() {
        out_chars -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Format localized error toast when applying terminal preferences fails.
pub(super) fn format_apply_error_toast(loc: UiLocale, err: &str) -> String {
    let safe = sanitize_terminal_error(err, MAX_TERMINAL_ERROR_CHARS);
    let msg = if safe.is_empty() {
        tr(loc, "未知错误", "unknown error")
    } else {
        &safe
    };
    match loc {
        UiLocale::ZhCn => format!("应用终端配置失败：{msg}"),
        UiLocale::EnUs => format!("Failed applying terminal config: {msg}"),
    }
}

/// Format localized error toast when resetting terminal overrides fails.
pub(super) fn format_reset_error_toast(loc: UiLocale, err: &str) -> String {
    let safe = sanitize_terminal_error(err, MAX_TERMINAL_ERROR_CHARS);
    let msg = if safe.is_empty() {
        tr(loc, "未知错误", "unknown error")
    } else {
        &safe
    };
    match loc {
        UiLocale::ZhCn => format!("重置终端配置失败：{msg}"),
        UiLocale::EnUs => format!("Failed resetting terminal overrides: {msg}"),
    }
}

/// Wire probe, Apply, and Reset buttons together and return the initial probe trigger closure.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_card_actions(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    card: &gtk4::Box,
    refresh_btn: &gtk4::Button,
    apply_btn: &gtk4::Button,
    reset_btn: &gtk4::Button,
    snapshot_ctx: &Rc<TerminalSnapshotCtx>,
    prefs_state: &Rc<RefCell<TerminalStudioPrefs>>,
    current_state: Rc<RefCell<Option<TerminalStudioState>>>,
    push_prefs: Rc<dyn Fn(&TerminalStudioPrefs)>,
    busy: Rc<Cell<bool>>,
    refresh_hook: RefreshHook,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let trigger_probe = wire_probe_trigger(
        runtime,
        coord,
        snapshot_ctx,
        refresh_btn,
        &refresh_hook,
        card,
    );
    wire_apply_action(
        runtime,
        coord,
        apply_btn,
        prefs_state,
        &busy,
        &refresh_hook,
        loc,
    );
    wire_reset_action(
        runtime,
        coord,
        reset_btn,
        current_state,
        push_prefs,
        busy,
        refresh_hook,
        loc,
    );
    trigger_probe
}

/// Build the background probe trigger, store it in `refresh_hook`, clear on destroy, and bind
/// `refresh_btn`.
fn wire_probe_trigger(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    snapshot_ctx: &Rc<TerminalSnapshotCtx>,
    refresh_btn: &gtk4::Button,
    refresh_hook: &RefreshHook,
    card: &gtk4::Box,
) -> Rc<dyn Fn()> {
    let trigger_probe: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let ctx_c = Rc::clone(snapshot_ctx);
        let r_btn_w = refresh_btn.downgrade();
        let probing = Rc::new(Cell::new(false));

        Rc::new(move || {
            if probing.replace(true) {
                return;
            }
            if let Some(btn) = r_btn_w.upgrade() {
                btn.set_sensitive(false);
            }
            let probing_done = Rc::clone(&probing);
            let r_done_w = r_btn_w.clone();
            let ctx_done = Rc::clone(&ctx_c);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (state_res, fonts) = tokio::join!(
                        tokio::task::spawn_blocking(probe_terminal_studio_state),
                        probe_font_catalog()
                    );
                    let state = state_res.unwrap_or_else(|_| probe_terminal_studio_state());
                    ProbedTerminalBundle { state, fonts }
                },
                move |bundle| {
                    probing_done.set(false);
                    if let Some(btn) = r_done_w.upgrade() {
                        btn.set_sensitive(true);
                    }
                    apply_terminal_probe_snapshot(&ctx_done, bundle);
                },
            );
        })
    };

    *refresh_hook.borrow_mut() = Some(Rc::clone(&trigger_probe));
    {
        let slot_clear = Rc::clone(refresh_hook);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    {
        let probe = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| probe());
    }
    trigger_probe
}

/// Wire the Apply Terminal Config button click handler.
fn wire_apply_action(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    apply_btn: &gtk4::Button,
    prefs_state: &Rc<RefCell<TerminalStudioPrefs>>,
    busy: &Rc<Cell<bool>>,
    refresh_hook: &RefreshHook,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let prefs_ref = Rc::clone(prefs_state);
    let busy_c = Rc::clone(busy);
    let slot = Rc::clone(refresh_hook);

    apply_btn.connect_clicked(move |btn| {
        if rt.read_only_mode || busy_c.replace(true) {
            return;
        }
        btn.set_sensitive(false);
        let snap = prefs_ref.borrow().clone();
        let btn_done_w = btn.downgrade();
        let busy_done = Rc::clone(&busy_c);
        let coord_done = coord_c.clone();
        let slot_done = Rc::clone(&slot);

        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || apply_terminal_studio_prefs(&snap))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
            },
            move |res| {
                busy_done.set(false);
                if let Some(b) = btn_done_w.upgrade() {
                    b.set_sensitive(true);
                }
                match res {
                    Ok(outcome) => {
                        let msg = format_apply_outcome_toast(loc, &outcome.applied_terminals);
                        coord_done.toast(&msg);
                    }
                    Err(err) => coord_done.toast(&format_apply_error_toast(loc, &err)),
                }
                if let Some(ref rf) = *slot_done.borrow() {
                    rf();
                }
            },
        );
    });
}

/// Wire the Reset Terminal Overrides button click handler with confirmation dialog.
#[allow(clippy::too_many_arguments)]
fn wire_reset_action(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    reset_btn: &gtk4::Button,
    current_state: Rc<RefCell<Option<TerminalStudioState>>>,
    push_prefs: Rc<dyn Fn(&TerminalStudioPrefs)>,
    busy: Rc<Cell<bool>>,
    refresh_hook: RefreshHook,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();

    reset_btn.connect_clicked(move |btn| {
        if rt.read_only_mode {
            return;
        }
        let heading = tr(
            loc,
            "恢复终端默认覆盖设置",
            "Reset Terminal Override Files",
        );
        let body_txt = tr(
            loc,
            "将备份并移除 NiriDesk 管理的独立终端覆盖片段，并恢复控件默认参数（不会删除您的个人主配置文件）。",
            "Back up and remove NiriDesk-managed terminal override drop-ins and restore default Studio settings (your personal main config stays intact).",
        );
        let accept = tr(loc, "恢复默认", "Reset Defaults");

        let rt_r = rt.clone();
        let coord_r = coord_c.clone();
        let state_r = Rc::clone(&current_state);
        let push_r = Rc::clone(&push_prefs);
        let busy_r = Rc::clone(&busy);
        let slot_r = Rc::clone(&refresh_hook);
        let btn_r_w = btn.downgrade();

        confirm_action(Some(btn), heading, body_txt, accept, move || {
            if busy_r.replace(true) {
                return;
            }
            if let Some(b) = btn_r_w.upgrade() {
                b.set_sensitive(false);
            }
            let targets = resolve_reset_targets(state_r.borrow().as_ref());

            let btn_done_w = btn_r_w.clone();
            let busy_done = Rc::clone(&busy_r);
            let coord_done = coord_r.clone();
            let slot_done = Rc::clone(&slot_r);
            let push_done = Rc::clone(&push_r);

            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(move || {
                        for kind in targets {
                            reset_terminal_overrides(kind)?;
                        }
                        Ok::<(), niridesk_sys::SystemOpsError>(())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    busy_done.set(false);
                    if let Some(b) = btn_done_w.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok(()) => {
                            push_done(&TerminalStudioPrefs::default());
                            coord_done.toast(tr(
                                loc,
                                "已备份并清除终端覆盖配置，控件已恢复默认。",
                                "Backed up and cleared terminal overrides; restored defaults.",
                            ));
                        }
                        Err(err) => coord_done.toast(&format_reset_error_toast(loc, &err)),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });
    });
}
