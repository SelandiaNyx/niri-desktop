//! Card `"perf-wakeup-sources"` — USB & ACPI sleep wakeup source controls with isolated persistence.
//!
//! - **What this file owns**:
//!   - USB `power/wakeup` toggle rows persisted to `/etc/udev/rules.d/67-niridesk-usb-wakeup.rules`.
//!   - Collapsible `/proc/acpi/wakeup` toggle rows persisted to `/etc/tmpfiles.d/98-niridesk-acpi-wakeup.conf`.
//! - **Explicitly does NOT own**: USB autosuspend (`66-niridesk-usb-no-autosuspend.rules` in
//!   `hwmon_usb_power.rs`) or RGB permissions (`65-niridesk-rgb.rules`).
//! - **Safety invariants**: Single-prompt Polkit execution off the GTK main thread; failed or
//!   rejected toggles revert switch state with a re-entrancy guard; raw device labels and toast
//!   errors pass through canonical 17-char whitespace-first Bidi/control sanitization while raw
//!   sysfs/ACPI IDs are preserved verbatim for backend calls.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    WakeupSourcesSnapshot, probe_wakeup_sources, set_usb_wakeup_via_polkit,
    toggle_acpi_wakeup_via_polkit,
};

use crate::domains::{
    DomainCoordinator, build_disclosure, build_empty_state, build_list, build_list_row,
    build_section_card, clear_box_children, make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::hwmon_usb_power::format_polkit_err;

const MAX_WAKEUP_LABEL_CHARS: usize = 96;
const MAX_WAKEUP_TOAST_CHARS: usize = 200;

/// Returns `true` for the canonical 17 Unicode Bidi override/isolate/mark, zero-width, word
/// joiner, and BOM format characters that can reorder or conceal glyphs in single-line UI text.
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

/// Whitespace-first, in-loop bounded canonical 17-char Bidi/control sanitizer for device labels
/// and toast errors: collapses whitespace before `char::is_control()` so line breaks/tabs never
/// fuse adjacent tokens, strips control + Bidi/ZWSP/BOM chars, and reserves `'…'` on truncation.
fn sanitize_wakeup_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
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

fn format_wakeup_join_err(
    fail_zh: &'static str,
    fail_en: &'static str,
    raw_err: &str,
    loc: UiLocale,
) -> String {
    let detail = sanitize_wakeup_text(raw_err, MAX_WAKEUP_TOAST_CHARS);
    let prefix = tr(loc, fail_zh, fail_en);
    if detail.is_empty() {
        prefix.to_string()
    } else {
        match loc {
            UiLocale::ZhCn => format!("{prefix}：{detail}"),
            UiLocale::EnUs => format!("{prefix}: {detail}"),
        }
    }
}

/// Build Domain 6 card `"perf-wakeup-sources"`.
pub(in crate::domains::performance_gaming) fn build_wakeup_sources_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "USB 与 ACPI 睡眠唤醒源", "USB & ACPI Wakeup Sources"),
        Some(tr(
            loc,
            "防止外设或主板事件误唤醒休眠系统，规则独立持久化至 udev 与 tmpfiles.d。",
            "Prevent unwanted wake-from-suspend events via isolated udev and tmpfiles.d rules.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh_btn);

    let usb_list = build_list();
    let acpi_list = build_list();
    let acpi_disc = build_disclosure(
        tr(loc, "ACPI 主板唤醒源", "ACPI Wakeup Sources"),
        None,
        false,
        &acpi_list,
    );

    body.append(&usb_list);
    body.append(&acpi_disc);

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let ul = usb_list;
        let al = acpi_list;
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let rt_bg = rt.clone();
            let cd_done = cd.clone();
            let ul_d = ul.clone();
            let al_d = al.clone();
            cd.spawn_scoped(
                &rt,
                async move { tokio::task::spawn_blocking(probe_wakeup_sources).await },
                move |res| {
                    let Ok(snap): Result<WakeupSourcesSnapshot, _> = res else { return };
                    clear_box_children(&ul_d);
                    clear_box_children(&al_d);

                    if snap.usb.is_empty() {
                        ul_d.append(&build_empty_state(
                            "drive-removable-media-usb-symbolic",
                            tr(loc, "未检测到支持唤醒的 USB 设备", "No wakeup-capable USB devices found"),
                            tr(loc, "接入支持睡眠唤醒的键鼠外设后刷新查看。", "Connect a wakeup-capable peripheral and refresh."),
                        ));
                    } else {
                        for dev in &snap.usb {
                            let safe_sys_id =
                                sanitize_wakeup_text(&dev.sys_id, MAX_WAKEUP_LABEL_CHARS);
                            let safe_vid = sanitize_wakeup_text(&dev.vid, MAX_WAKEUP_LABEL_CHARS);
                            let safe_pid = sanitize_wakeup_text(&dev.pid, MAX_WAKEUP_LABEL_CHARS);
                            let safe_label =
                                sanitize_wakeup_text(&dev.label, MAX_WAKEUP_LABEL_CHARS);
                            let title_text = if safe_label.is_empty() {
                                if safe_sys_id.is_empty() {
                                    tr(loc, "USB 唤醒设备", "USB Wakeup Device").to_string()
                                } else {
                                    safe_sys_id.clone()
                                }
                            } else {
                                safe_label
                            };
                            let id_pair = match (safe_vid.is_empty(), safe_pid.is_empty()) {
                                (false, false) => format!("{safe_vid}:{safe_pid}"),
                                (false, true) => safe_vid,
                                (true, false) => safe_pid,
                                (true, true) => String::new(),
                            };
                            let sub = match (id_pair.is_empty(), safe_sys_id.is_empty()) {
                                (false, false) => format!("{id_pair} · {safe_sys_id}"),
                                (false, true) => id_pair,
                                (true, false) => safe_sys_id,
                                (true, true) => String::new(),
                            };
                            let row = build_list_row(
                                Some("input-keyboard-symbolic"),
                                &title_text,
                                (!sub.is_empty()).then_some(sub.as_str()),
                                false,
                            );
                            row.title.add_css_class("nd-user-content");
                            if let Some(sub) = &row.subtitle {
                                sub.add_css_class("nd-user-content");
                            }
                            let sw = gtk4::Switch::builder()
                                .active(dev.enabled)
                                .sensitive(!ro)
                                .valign(gtk4::Align::Center)
                                .build();
                            set_pointer(&sw);
                            sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                                row.title.upcast_ref()
                            ])]);
                            let guard = Rc::new(Cell::new(false));
                            let sys_id = dev.sys_id.clone();
                            let vid = dev.vid.clone();
                            let pid = dev.pid.clone();
                            let rt_u = rt_bg.clone();
                            let cd_u = cd_done.clone();
                            sw.connect_state_set(move |sw_ref, desired| {
                                if guard.get() {
                                    return glib::Propagation::Proceed;
                                }
                                let sw_c = sw_ref.clone();
                                let g_c = Rc::clone(&guard);
                                let s = sys_id.clone();
                                let v = vid.clone();
                                let p = pid.clone();
                                let cd_end = cd_u.clone();
                                cd_u.spawn_scoped(
                                    &rt_u,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            set_usb_wakeup_via_polkit(&s, &v, &p, desired)
                                        })
                                        .await
                                    },
                                    move |r| match r {
                                        Ok(Ok(())) => cd_end.toast(tr(loc, "已更新 USB 唤醒策略。", "Updated USB wakeup policy.")),
                                        Ok(Err(e)) => {
                                            g_c.set(true);
                                            sw_c.set_active(!desired);
                                            g_c.set(false);
                                            let msg = format_polkit_err(
                                                &e,
                                                "已取消授权",
                                                "Authorization cancelled",
                                                "更新 USB 唤醒策略失败",
                                                "Failed to update USB wakeup policy",
                                                loc,
                                            );
                                            cd_end.toast(&msg);
                                        }
                                        Err(e) => {
                                            g_c.set(true);
                                            sw_c.set_active(!desired);
                                            g_c.set(false);
                                            let msg = format_wakeup_join_err(
                                                "更新 USB 唤醒策略失败",
                                                "Failed to update USB wakeup policy",
                                                &e.to_string(),
                                                loc,
                                            );
                                            cd_end.toast(&msg);
                                        }
                                    },
                                );
                                glib::Propagation::Proceed
                            });
                            row.trailing.append(&sw);
                            ul_d.append(&row.root);
                        }
                    }

                    if snap.acpi.is_empty() {
                        al_d.append(&build_empty_state(
                            "computer-symbolic",
                            tr(loc, "无法读取 ACPI 唤醒源列表", "No ACPI wakeup entries reported"),
                            tr(loc, "当前内核未暴露可调唤醒节点。", "This kernel exposes no ACPI wakeup nodes."),
                        ));
                    } else {
                        for entry in &snap.acpi {
                            let safe_dev =
                                sanitize_wakeup_text(&entry.device, MAX_WAKEUP_LABEL_CHARS);
                            let safe_state =
                                sanitize_wakeup_text(&entry.s_state, MAX_WAKEUP_LABEL_CHARS);
                            let safe_label =
                                sanitize_wakeup_text(&entry.label, MAX_WAKEUP_LABEL_CHARS);
                            let title_text = if safe_dev.is_empty() {
                                tr(loc, "ACPI 节点", "ACPI Node").to_string()
                            } else {
                                safe_dev
                            };
                            let sub = match (safe_state.is_empty(), safe_label.is_empty()) {
                                (false, false) => format!("{safe_state} · {safe_label}"),
                                (false, true) => safe_state,
                                (true, false) => safe_label,
                                (true, true) => String::new(),
                            };
                            let row = build_list_row(
                                Some("system-shutdown-symbolic"),
                                &title_text,
                                (!sub.is_empty()).then_some(sub.as_str()),
                                false,
                            );
                            row.title.add_css_class("nd-user-content");
                            if let Some(sub) = &row.subtitle {
                                sub.add_css_class("nd-user-content");
                            }
                            let sw = gtk4::Switch::builder()
                                .active(entry.enabled)
                                .sensitive(!ro)
                                .valign(gtk4::Align::Center)
                                .build();
                            set_pointer(&sw);
                            sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                                row.title.upcast_ref()
                            ])]);
                            let guard = Rc::new(Cell::new(false));
                            let code = entry.device.clone();
                            let rt_a = rt_bg.clone();
                            let cd_a = cd_done.clone();
                            sw.connect_state_set(move |sw_ref, desired| {
                                if guard.get() {
                                    return glib::Propagation::Proceed;
                                }
                                let sw_c = sw_ref.clone();
                                let g_c = Rc::clone(&guard);
                                let d = code.clone();
                                let cd_end = cd_a.clone();
                                cd_a.spawn_scoped(
                                    &rt_a,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            toggle_acpi_wakeup_via_polkit(&d, !desired)
                                        })
                                        .await
                                    },
                                    move |r| match r {
                                        Ok(Ok(())) => cd_end.toast(tr(loc, "已更新 ACPI 唤醒策略。", "Updated ACPI wakeup policy.")),
                                        Ok(Err(e)) => {
                                            g_c.set(true);
                                            sw_c.set_active(!desired);
                                            g_c.set(false);
                                            let msg = format_polkit_err(
                                                &e,
                                                "已取消授权",
                                                "Authorization cancelled",
                                                "更新 ACPI 唤醒策略失败",
                                                "Failed to update ACPI wakeup policy",
                                                loc,
                                            );
                                            cd_end.toast(&msg);
                                        }
                                        Err(e) => {
                                            g_c.set(true);
                                            sw_c.set_active(!desired);
                                            g_c.set(false);
                                            let msg = format_wakeup_join_err(
                                                "更新 ACPI 唤醒策略失败",
                                                "Failed to update ACPI wakeup policy",
                                                &e.to_string(),
                                                loc,
                                            );
                                            cd_end.toast(&msg);
                                        }
                                    },
                                );
                                glib::Propagation::Proceed
                            });
                            row.trailing.append(&sw);
                            al_d.append(&row.root);
                        }
                    }
                },
            );
        })
    };

    {
        let rf = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }

    do_refresh();
    card
}
