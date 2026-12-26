//! Domain 4 Submodule (Sub-tab 3 `"capture"`) — Live Niri `26.04` Dynamic Screencast Control
//! & Privacy Shield Summary (`"capture-dynamic-cast"`).
//!
//! - **What this file owns**:
//!   - Live inspection of active `NiriClient::casts()` streams (`PipeWire` & `wlr-screencopy`).
//!   - Dynamic target controls (Switch to Window, Switch to Monitor, Clear Target) shown strictly
//!     when `cast.is_dynamic_target == true`.
//!   - Session termination (`StopCast { session_id }`) shown strictly for `NiriCastKind::PipeWire`.
//!   - Read-only count of custom window rules with `block-out-from "screencast"` enabled plus a
//!     deep-jump shortcut to Domain 9 window rules (`notif-window-rules`).
//! - **Explicitly does NOT touch**: Never writes `conf/custom-window-rules.kdl` or starts/stops
//!   `niridesk-capture record` (`capture_record/`).
//! - **Fault-isolation boundaries**: Degrades gracefully when Niri IPC is offline or in
//!   `read_only_mode`; uses Domain 4 borderless `.nd-list` row grammar to keep minimum width compact.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    NiriCast, NiriCastKind, NiriCastTarget, NiriClient, NiriError, NiriWindow,
    load_custom_window_rules,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card, set_badge_state,
    set_pointer,
};
use crate::runtime::StudioRuntime;

/// Max visible Unicode scalar values for sanitized compositor output names.
const MAX_OUTPUT_NAME_CHARS: usize = 64;
/// Max visible Unicode scalar values for sanitized compositor error toast bodies.
const MAX_CAST_ERROR_CHARS: usize = 200;

/// Canonical 17-char set of Unicode Bidi overrides/isolates/marks, ZWSP/ZWNJ/ZWJ, WJ, and BOM.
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

/// Whitespace-first bounded sanitization for untrusted compositor output names shown in labels.
fn sanitize_cast_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_bidi_or_format_char(ch) {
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
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Format a compositor cast-action error as a sanitized single-language toast message.
fn format_cast_error(err: &NiriError, loc: UiLocale) -> String {
    let raw = match err {
        NiriError::SocketNotFound => {
            return tr(
                loc,
                "投屏操作失败：未连接到合成器",
                "Cast action failed: compositor IPC offline",
            )
            .to_string();
        }
        other => other.to_string(),
    };
    let cleaned = sanitize_cast_display_text(&raw, MAX_CAST_ERROR_CHARS);
    let body = if cleaned.is_empty() {
        tr(loc, "未知错误", "unknown error").to_string()
    } else {
        cleaned
    };
    match loc {
        UiLocale::ZhCn => format!("投屏操作失败：{body}"),
        UiLocale::EnUs => format!("Cast action failed: {body}"),
    }
}

/// Run a cast IPC action scoped to the current coordinator generation and toast sanitized errors.
fn spawn_cast_action<Fut>(rt: &StudioRuntime, coord: &DomainCoordinator, loc: UiLocale, fut: Fut)
where
    Fut: std::future::Future<Output = Result<(), NiriError>> + Send + 'static,
{
    let cd_end = coord.clone();
    coord.spawn_scoped(rt, fut, move |res| {
        if let Err(err) = res {
            cd_end.toast(&format_cast_error(&err, loc));
        }
    });
}

/// Build Card `"capture-dynamic-cast"` for Domain 4 Sub-Tab `"capture"`.
pub(super) fn build_screencast_control_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "动态投屏与共享管理", "Dynamic Cast & Screen Sharing"),
        Some(tr(
            loc,
            "实时查看活跃投屏流；仅动态投屏会话开放目标切换，普通固定录屏仅提供状态与停止控制。",
            "Inspect active screencast streams. Dynamic target switching is shown only for dynamic sessions; fixed casts show status and stop only.",
        )),
    );

    let count_badge = gtk4::Label::new(None);
    set_badge_state(
        &count_badge,
        BadgeKind::Neutral,
        tr(loc, "未检测", "Idle"),
    );
    actions.append(&count_badge);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&refresh_btn);
    actions.append(&refresh_btn);

    let casts_list = build_list();
    let render_empty = move |list: &gtk4::Box| {
        while let Some(ch) = list.first_child() {
            list.remove(&ch);
        }
        let row = build_list_row(
            Some("video-display-symbolic"),
            tr(loc, "当前没有活跃投屏会话", "No active screencast sessions"),
            Some(tr(
                loc,
                "当浏览器、会议软件或录屏工具开始共享画面时会自动列出",
                "Streams appear here automatically when a browser, meeting app, or recorder shares the screen",
            )),
            false,
        );
        list.append(&row.root);
    };
    render_empty(&casts_list);
    body.append(&casts_list);

    let load_casts = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_w = casts_list.downgrade();
        let badge_w = count_badge.downgrade();
        move || {
            if rt.read_only_mode {
                return;
            }
            let rt_inner = rt.clone();
            let coord_done = coord_c.clone();
            let list_done_w = list_w.clone();
            let badge_done_w = badge_w.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let client = NiriClient::from_env()?;
                    let casts = client.casts().await?;
                    // Fetch live business windows (excluding Studio itself) & outputs for explicit dynamic targeting.
                    let windows: Vec<NiriWindow> = client
                        .windows()
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|w| {
                            !w.app_id
                                .as_deref()
                                .is_some_and(|id| id.eq_ignore_ascii_case("org.niridesk.Studio"))
                        })
                        .collect();
                    let mut outputs: Vec<String> = client
                        .outputs()
                        .await
                        .unwrap_or_default()
                        .into_keys()
                        .collect();
                    outputs.sort();
                    Ok::<(Vec<NiriCast>, Vec<NiriWindow>, Vec<String>), niridesk_sys::NiriError>((
                        casts, windows, outputs,
                    ))
                },
                move |res| {
                    let (Some(list_done), Some(badge_done)) =
                        (list_done_w.upgrade(), badge_done_w.upgrade())
                    else {
                        return;
                    };
                    match res {
                    Ok((casts, windows, outputs)) => {
                        while let Some(ch) = list_done.first_child() {
                            list_done.remove(&ch);
                        }
                        if casts.is_empty() {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Neutral,
                                tr(loc, "无活跃会话", "0 active"),
                            );
                            render_empty(&list_done);
                            return;
                        }
                        let count_txt = match loc {
                            UiLocale::ZhCn => format!("{} 路活跃", casts.len()),
                            UiLocale::EnUs => format!("{} active", casts.len()),
                        };
                        set_badge_state(&badge_done, BadgeKind::Warn, &count_txt);
                        for cast in casts {
                            let (target_str, target_is_user) = match cast.target {
                                NiriCastTarget::Nothing {} => (
                                    tr(loc, "当前无画面（已清空）", "No target (cleared)")
                                        .to_string(),
                                    false,
                                ),
                                NiriCastTarget::Output { ref name } => {
                                    let safe_name =
                                        sanitize_cast_display_text(name, MAX_OUTPUT_NAME_CHARS);
                                    let txt = match loc {
                                        UiLocale::ZhCn => format!("显示器 {safe_name}"),
                                        UiLocale::EnUs => format!("Monitor {safe_name}"),
                                    };
                                    (txt, true)
                                }
                                NiriCastTarget::Window { id } => (
                                    match loc {
                                        UiLocale::ZhCn => format!("窗口 #{id}"),
                                        UiLocale::EnUs => format!("Window #{id}"),
                                    },
                                    false,
                                ),
                                NiriCastTarget::Other => (
                                    tr(loc, "未知目标", "Unknown target").to_string(),
                                    false,
                                ),
                            };
                            let kind_str = match cast.kind {
                                NiriCastKind::PipeWire => "PipeWire",
                                NiriCastKind::WlrScreencopy => "wlr-screencopy",
                                NiriCastKind::Other => tr(loc, "其他", "Other"),
                            };
                            let sub = match (loc, cast.is_dynamic_target) {
                                (UiLocale::ZhCn, true) => {
                                    format!("{kind_str} · 动态目标 · 会话 #{}", cast.session_id)
                                }
                                (UiLocale::ZhCn, false) => {
                                    format!("{kind_str} · 固定目标 · 会话 #{}", cast.session_id)
                                }
                                (UiLocale::EnUs, true) => {
                                    format!("{kind_str} · Dynamic · Session #{}", cast.session_id)
                                }
                                (UiLocale::EnUs, false) => {
                                    format!("{kind_str} · Fixed · Session #{}", cast.session_id)
                                }
                            };
                            let row = build_list_row(
                                Some("video-display-symbolic"),
                                &target_str,
                                Some(&sub),
                                false,
                            );
                            if target_is_user {
                                row.title.add_css_class("nd-user-content");
                            }

                            if cast.is_dynamic_target {
                                let win_target_id = windows.first().map(|w| w.id);
                                let win_btn = gtk4::Button::with_label(tr(loc, "切至窗口", "Window"));
                                win_btn.add_css_class("nd-pill-btn");
                                win_btn.set_sensitive(win_target_id.is_some());
                                set_pointer(&win_btn);
                                if let Some(wid) = win_target_id {
                                    let r = rt_inner.clone();
                                    let cd = coord_done.clone();
                                    win_btn.connect_clicked(move |_| {
                                        spawn_cast_action(&r, &cd, loc, async move {
                                            let c = NiriClient::from_env()?;
                                            c.set_dynamic_cast_window(Some(wid)).await
                                        });
                                    });
                                }
                                row.trailing.append(&win_btn);

                                let mon_target_name = outputs.first().cloned();
                                let mon_btn = gtk4::Button::with_label(tr(loc, "切至屏幕", "Monitor"));
                                mon_btn.add_css_class("nd-pill-btn");
                                mon_btn.set_sensitive(mon_target_name.is_some());
                                set_pointer(&mon_btn);
                                if let Some(out_name) = mon_target_name {
                                    let r = rt_inner.clone();
                                    let cd = coord_done.clone();
                                    mon_btn.connect_clicked(move |_| {
                                        let name_c = out_name.clone();
                                        spawn_cast_action(&r, &cd, loc, async move {
                                            let c = NiriClient::from_env()?;
                                            c.set_dynamic_cast_monitor(Some(name_c)).await
                                        });
                                    });
                                }
                                row.trailing.append(&mon_btn);

                                let clr_btn = gtk4::Button::with_label(tr(loc, "清空", "Clear"));
                                clr_btn.add_css_class("nd-pill-btn");
                                set_pointer(&clr_btn);
                                {
                                    let r = rt_inner.clone();
                                    let cd = coord_done.clone();
                                    clr_btn.connect_clicked(move |_| {
                                        spawn_cast_action(&r, &cd, loc, async move {
                                            let c = NiriClient::from_env()?;
                                            c.clear_dynamic_cast_target().await
                                        });
                                    });
                                }
                                row.trailing.append(&clr_btn);
                            }

                            if cast.kind == NiriCastKind::PipeWire {
                                let stop_btn = gtk4::Button::with_label(tr(loc, "停止", "Stop"));
                                stop_btn.add_css_class("nd-pill-btn");
                                set_pointer(&stop_btn);
                                let sid = cast.session_id;
                                let r = rt_inner.clone();
                                let cd = coord_done.clone();
                                stop_btn.connect_clicked(move |_| {
                                    spawn_cast_action(&r, &cd, loc, async move {
                                        let c = NiriClient::from_env()?;
                                        c.stop_cast(sid).await
                                    });
                                });
                                row.trailing.append(&stop_btn);
                            }
                            list_done.append(&row.root);
                        }
                    }
                    Err(_) => {
                        set_badge_state(
                            &badge_done,
                            BadgeKind::Neutral,
                            tr(loc, "离线", "Offline"),
                        );
                        render_empty(&list_done);
                    }
                    }
                },
            );
        }
    };

    {
        let f = load_casts.clone();
        refresh_btn.connect_clicked(move |_| f());
    }
    load_casts();

    // Privacy shield summary row linking straight to Domain 9 custom window rules.
    let init_privacy_title = match loc {
        UiLocale::ZhCn => "隐私防窥规则：检测中…",
        UiLocale::EnUs => "Privacy Shield: checking…",
    };
    let privacy_list = build_list();
    let privacy_row = build_list_row(
        Some("security-high-symbolic"),
        init_privacy_title,
        Some(tr(
            loc,
            "在通知与规则页面为敏感应用开启防投屏屏蔽",
            "Toggle screencast privacy blocking per app in Window Rules",
        )),
        false,
    );
    if !runtime.read_only_mode {
        let niri_dir = runtime
            .niri_root_config
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf();
        let title_w = privacy_row.title.downgrade();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    load_custom_window_rules(&niri_dir)
                        .into_iter()
                        .filter(|r| r.enabled && r.block_out_from_screencast)
                        .count()
                })
                .await
                .unwrap_or(0)
            },
            move |shielded_count| {
                if let Some(title_lbl) = title_w.upgrade() {
                    let privacy_title = match loc {
                        UiLocale::ZhCn => format!("隐私防窥规则：已保护 {shielded_count} 个应用"),
                        UiLocale::EnUs => {
                            format!("Privacy Shield: {shielded_count} protected rule(s)")
                        }
                    };
                    title_lbl.set_text(&privacy_title);
                }
            },
        );
    } else {
        let privacy_title = match loc {
            UiLocale::ZhCn => "隐私防窥规则：已保护 0 个应用",
            UiLocale::EnUs => "Privacy Shield: 0 protected rule(s)",
        };
        privacy_row.title.set_text(privacy_title);
    }
    let jump_btn = gtk4::Button::with_label(tr(loc, "前往规则", "Open Rules"));
    jump_btn.add_css_class("nd-pill-btn");
    set_pointer(&jump_btn);
    {
        let coord_c = coord.clone();
        jump_btn.connect_clicked(move |_| {
            coord_c.navigate_to(StudioTab::NotificationsKeybinds, "notif-window-rules");
        });
    }
    privacy_row.trailing.append(&jump_btn);
    privacy_list.append(&privacy_row.root);
    body.append(&privacy_list);

    card
}
