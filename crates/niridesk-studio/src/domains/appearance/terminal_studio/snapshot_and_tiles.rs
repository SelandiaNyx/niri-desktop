//! Probe snapshot applier and universal 5-terminal switcher tile builder for
//! `"appearance-terminal"`.
//!
//! - **What this file owns**: `TerminalSnapshotCtx`, `apply_terminal_probe_snapshot`, and
//!   `build_terminal_tile` (handling default/Nerd Font badges, Set Default / Test Launch / Install
//!   actions, monospace font dropdown hydration, and Shell/Starship status badges).
//! - **Does NOT own**: Preview CSS (`preview_and_helpers.rs`), control grid (`controls_grid.rs`),
//!   or Apply/Reset orchestration (`card.rs`).
//! - **Safety boundaries**: All mutating/launch calls dispatch via `coord.spawn_scoped` off the
//!   GTK main thread and honor `runtime.read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    TerminalKind, TerminalStudioPrefs, TerminalStudioState, launch_test_terminal,
    set_default_terminal_emulator,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, configure_ellipsize, set_badge_state,
    set_pointer,
};
use crate::runtime::StudioRuntime;

use super::card::sanitize_terminal_error;
use super::preview_and_helpers::{FEATURED_TERMINALS, ProbedTerminalBundle, RefreshHook};

pub(super) struct TerminalSnapshotCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) terminal_grid: gtk4::FlowBox,
    pub(super) active_term_badge: gtk4::Label,
    pub(super) nerd_badge: gtk4::Label,
    pub(super) shell_badge: gtk4::Label,
    pub(super) starship_badge: gtk4::Label,
    pub(super) font_dd: gtk4::DropDown,
    pub(super) mono_font_items: Rc<RefCell<Vec<String>>>,
    pub(super) current_state: Rc<RefCell<Option<TerminalStudioState>>>,
    pub(super) busy: Rc<Cell<bool>>,
    pub(super) refresh_hook: RefreshHook,
    pub(super) push_prefs: Rc<dyn Fn(&TerminalStudioPrefs)>,
    pub(super) title_lbl: gtk4::Label,
    pub(super) loc: UiLocale,
    pub(super) ro: bool,
    pub(super) ro_tip: &'static str,
}

/// Maximum visible Unicode scalar values kept in sanitized terminal error toasts.
const MAX_TERMINAL_ERROR_CHARS: usize = 200;

/// Format localized error toast when setting the default terminal emulator fails.
pub(super) fn format_set_default_error_toast(loc: UiLocale, err: &str) -> String {
    let safe = sanitize_terminal_error(err, MAX_TERMINAL_ERROR_CHARS);
    let msg = if safe.is_empty() {
        tr(loc, "未知错误", "unknown error")
    } else {
        &safe
    };
    match loc {
        UiLocale::ZhCn => format!("切换默认终端失败：{msg}"),
        UiLocale::EnUs => format!("Failed setting default terminal: {msg}"),
    }
}

/// Format localized error toast when launching a test terminal fails.
pub(super) fn format_test_launch_error_toast(loc: UiLocale, err: &str) -> String {
    let safe = sanitize_terminal_error(err, MAX_TERMINAL_ERROR_CHARS);
    let msg = if safe.is_empty() {
        tr(loc, "未知错误", "unknown error")
    } else {
        &safe
    };
    match loc {
        UiLocale::ZhCn => format!("测试启动失败：{msg}"),
        UiLocale::EnUs => format!("Failed launching test terminal: {msg}"),
    }
}

/// Format the miniature preview title from default terminal kind and optional shell path.
///
/// Omits the `" — "` separator when the sanitized shell basename is empty (e.g. a shell path
/// containing only Bidi overrides, control characters, or whitespace).
pub(super) fn format_terminal_preview_title(
    active_default: Option<TerminalKind>,
    current_shell: Option<&str>,
) -> String {
    let term_title = active_default
        .map(|k| k.display_name())
        .unwrap_or("Terminal");
    let raw_shell = current_shell.unwrap_or("sh");
    let shell_base = sanitize_terminal_error(
        std::path::Path::new(raw_shell)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("sh"),
        32,
    );
    if shell_base.is_empty() {
        term_title.to_string()
    } else {
        format!("{term_title} — {shell_base}")
    }
}

pub(super) fn apply_terminal_probe_snapshot(
    ctx: &TerminalSnapshotCtx,
    bundle: ProbedTerminalBundle,
) {
    let ProbedTerminalBundle { state, fonts } = bundle;
    let loc = ctx.loc;

    // Default terminal header badge
    if let Some(def) = state.active_default {
        set_badge_state(&ctx.active_term_badge, BadgeKind::Ok, def.display_name());
    } else {
        set_badge_state(
            &ctx.active_term_badge,
            BadgeKind::Warn,
            tr(loc, "未检测到终端", "No Terminal"),
        );
    }

    // Nerd Font badge
    if !fonts.fontconfig_available {
        set_badge_state(
            &ctx.nerd_badge,
            BadgeKind::Warn,
            tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable"),
        );
    } else if fonts.has_nerd_font {
        let txt = match loc {
            UiLocale::ZhCn => format!("Nerd Font 已就绪 ({})", fonts.nerd_fonts.len()),
            UiLocale::EnUs => format!("Nerd Font Ready ({})", fonts.nerd_fonts.len()),
        };
        set_badge_state(&ctx.nerd_badge, BadgeKind::Ok, &txt);
    } else {
        set_badge_state(
            &ctx.nerd_badge,
            BadgeKind::Neutral,
            tr(loc, "无 Nerd Font", "No Nerd Font"),
        );
    }

    // Rebuild Universal Installed Terminal Switcher tiles
    while let Some(child) = ctx.terminal_grid.first_child() {
        ctx.terminal_grid.remove(&child);
    }
    for kind in FEATURED_TERMINALS {
        let tile = build_terminal_tile(ctx, &state, kind);
        append_tile_to_grid(&ctx.terminal_grid, &tile, 190);
    }

    // Populate monospace font dropdown (index 0 = "" -> system default monospace)
    let mut font_values = vec![String::new()];
    let mut font_labels =
        vec![tr(loc, "跟随系统默认等宽字体", "System Default Monospace").to_string()];
    for fam in &fonts.mono_fonts {
        if !font_values.iter().any(|f| f == fam) {
            font_values.push(fam.clone());
            font_labels.push(fam.clone());
        }
    }
    if !state.prefs.font_family.trim().is_empty()
        && !font_values.iter().any(|f| f == &state.prefs.font_family)
    {
        font_values.insert(1, state.prefs.font_family.clone());
        font_labels.insert(1, state.prefs.font_family.clone());
    }
    let refs: Vec<&str> = font_labels.iter().map(String::as_str).collect();
    let model = gtk4::StringList::new(&refs);
    ctx.font_dd.set_model(Some(&model));
    ctx.font_dd.set_sensitive(true);
    *ctx.mono_font_items.borrow_mut() = font_values;

    // Shell & Starship status (sanitize untrusted shell paths against Bidi/control spoofing)
    let shell_short = sanitize_terminal_error(state.current_shell.as_deref().unwrap_or("sh"), 64);
    ctx.shell_badge.set_text(&shell_short);
    ctx.title_lbl.set_text(&format_terminal_preview_title(
        state.active_default,
        state.current_shell.as_deref(),
    ));

    if state.starship_installed && state.starship_config_exists {
        set_badge_state(
            &ctx.starship_badge,
            BadgeKind::Ok,
            tr(loc, "已启用", "Configured"),
        );
    } else if state.starship_installed {
        set_badge_state(
            &ctx.starship_badge,
            BadgeKind::Accent,
            tr(loc, "已安装 · 默认预设", "Installed · Default"),
        );
    } else {
        set_badge_state(
            &ctx.starship_badge,
            BadgeKind::Neutral,
            tr(loc, "未安装", "Not Installed"),
        );
    }

    let prefs_snap = state.prefs.clone();
    *ctx.current_state.borrow_mut() = Some(state);
    (ctx.push_prefs)(&prefs_snap);
}

fn build_terminal_tile(
    ctx: &TerminalSnapshotCtx,
    state: &TerminalStudioState,
    kind: TerminalKind,
) -> gtk4::Box {
    let loc = ctx.loc;
    let ro = ctx.ro;
    let ro_tip = ctx.ro_tip;

    let info_opt = state.terminals.iter().find(|t| t.kind == kind);
    let installed = info_opt.is_some_and(|i| i.installed);
    let is_default = info_opt.is_some_and(|i| i.is_default);
    let supports_ov = info_opt.is_some_and(|i| i.supports_overrides);
    let live_reload = info_opt.is_some_and(|i| i.supports_live_reload);

    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    tile.add_css_class("nd-tile");
    if is_default {
        tile.add_css_class("selected");
    }
    tile.set_hexpand(true);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name_lbl = gtk4::Label::new(Some(kind.display_name()));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.set_hexpand(true);
    configure_ellipsize(&name_lbl, 20);

    let badge = gtk4::Label::new(None);
    if is_default {
        set_badge_state(
            &badge,
            BadgeKind::Accent,
            tr(loc, "当前默认 (Mod+Return)", "Default (Mod+Return)"),
        );
    } else if installed {
        set_badge_state(&badge, BadgeKind::Ok, tr(loc, "已安装", "Installed"));
    } else {
        set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "未安装", "Not Installed"));
    }
    hdr.append(&name_lbl);
    hdr.append(&badge);

    let cap_txt = if !installed {
        tr(loc, "可从软件仓库检索安装", "Available in Arch repositories")
    } else if supports_ov && live_reload {
        tr(loc, "支持实时热重载覆盖配置", "Managed overrides · Live reload")
    } else if supports_ov {
        tr(loc, "支持统一覆盖配置", "Managed overrides")
    } else {
        tr(loc, "独立配置模式", "Standalone configuration")
    };
    let cap_lbl = gtk4::Label::new(Some(cap_txt));
    cap_lbl.add_css_class("nd-caption");
    cap_lbl.set_halign(gtk4::Align::Start);
    cap_lbl.set_xalign(0.0);
    cap_lbl.set_wrap(true);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    if installed {
        let def_btn = gtk4::Button::with_label(if is_default {
            tr(loc, "默认目标", "Active Default")
        } else {
            tr(loc, "设为默认", "Set Default")
        });
        def_btn.add_css_class("nd-pill-btn");
        def_btn.set_sensitive(!ro && !is_default);
        if ro {
            def_btn.set_tooltip_text(Some(ro_tip));
        }
        set_pointer(&def_btn);

        let rt_s = ctx.runtime.clone();
        let coord_s = ctx.coord.clone();
        let busy_s = Rc::clone(&ctx.busy);
        let slot_s = Rc::clone(&ctx.refresh_hook);
        def_btn.connect_clicked(move |b| {
            if rt_s.read_only_mode || busy_s.replace(true) {
                return;
            }
            b.set_sensitive(false);
            let busy_done = Rc::clone(&busy_s);
            let coord_done = coord_s.clone();
            let slot_done = Rc::clone(&slot_s);
            coord_s.spawn_scoped(
                &rt_s,
                async move {
                    tokio::task::spawn_blocking(move || set_default_terminal_emulator(kind))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    busy_done.set(false);
                    match res {
                        Ok(()) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => {
                                format!("已将 {} 设为默认终端（Mod+Return）。", kind.display_name())
                            }
                            UiLocale::EnUs => {
                                format!(
                                    "Set {} as default terminal (Mod+Return).",
                                    kind.display_name()
                                )
                            }
                        }),
                        Err(err) => {
                            coord_done.toast(&format_set_default_error_toast(loc, &err))
                        }
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });

        let test_btn = gtk4::Button::with_label(tr(loc, "测试启动", "Test Launch"));
        test_btn.add_css_class("nd-pill-btn");
        test_btn.set_sensitive(!ro);
        if ro {
            test_btn.set_tooltip_text(Some(ro_tip));
        }
        set_pointer(&test_btn);

        let rt_l = ctx.runtime.clone();
        let coord_l = ctx.coord.clone();
        test_btn.connect_clicked(move |_| {
            if rt_l.read_only_mode {
                return;
            }
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt_l,
                async move {
                    tokio::task::spawn_blocking(move || launch_test_terminal(kind))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    if let Err(err) = res {
                        coord_done.toast(&format_test_launch_error_toast(loc, &err));
                    }
                },
            );
        });

        btn_row.append(&def_btn);
        btn_row.append(&test_btn);
    } else {
        let install_btn = gtk4::Button::with_label(tr(loc, "前往安装", "Install"));
        install_btn.add_css_class("nd-pill-btn");
        set_pointer(&install_btn);
        let coord_j = ctx.coord.clone();
        install_btn.connect_clicked(move |_| {
            coord_j.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
        });
        btn_row.append(&install_btn);
    }

    tile.append(&hdr);
    tile.append(&cap_lbl);
    tile.append(&btn_row);
    tile
}
