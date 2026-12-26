//! Polkit-authenticated apply-ZRAM and maintenance-guard toggle handlers with confirmation dialogs.
//!
//! - **What this file owns**: Confirmation prompts, background Polkit execution, and reactive
//!   status/toast updates for Apply ZRAM and `systemd-oomd`/`fstrim.timer` switches.
//! - **Safety & cycle boundaries**: Captures only `glib::WeakRef` handles to GTK widgets inside
//!   clicked/state-set/confirm/async closures, keeps raw config expressions for backend Polkit
//!   writes, and strips whitespace/control/17-char Bidi-BOM-ZWSP noise before displaying dynamic
//!   strings or backend error messages.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, apply_zram_config_via_polkit, probe_power_hardware_status,
    toggle_system_maintenance_unit_via_polkit,
};

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

use super::super::{confirm_destructive_with_cancel, confirm_suggested};
use super::card::ZramStatusApplier;
use super::helpers::{is_zram_generator_installed, probe_active_zram_devices};

/// Upper bound on displayed ZRAM expressions/algorithms inside confirmation prompts.
const MAX_ZRAM_FIELD_CHARS: usize = 64;
/// Upper bound on displayed backend error messages in status labels and toasts.
const MAX_ERROR_DISPLAY_CHARS: usize = 160;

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

/// Sanitize untrusted single-line text for GTK labels, dialogs, and toasts.
///
/// Collapses whitespace (including `\r`, `\n`, `\t`, NBSP) *before* `char::is_control()` so line
/// breaks separate tokens cleanly instead of concatenating adjacent text into a spoofed token.
fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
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
        if max_chars == 1 {
            return "…".to_string();
        }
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

/// Format a localized error message with sanitized, bounded backend detail text.
fn format_action_error(loc: UiLocale, prefix_zh: &str, prefix_en: &str, err: &str) -> String {
    let clean = sanitize_display_text(err, MAX_ERROR_DISPLAY_CHARS);
    match (loc, clean.is_empty()) {
        (UiLocale::ZhCn, true) => format!("{prefix_zh}。"),
        (UiLocale::ZhCn, false) => format!("{prefix_zh}：{clean}"),
        (UiLocale::EnUs, true) => format!("{prefix_en}."),
        (UiLocale::EnUs, false) => format!("{prefix_en}: {clean}"),
    }
}

/// Update the weak status label and show a toast only when at least one card widget is alive.
fn report_action_outcome(
    control_alive: Option<()>,
    st_done: &glib::WeakRef<gtk4::Label>,
    coord: &DomainCoordinator,
    is_err: bool,
    msg: &str,
) {
    let st_alive = st_done.upgrade().map(|st| {
        if is_err {
            st.add_css_class("error");
        } else {
            st.remove_css_class("error");
        }
        st.set_text(msg);
    });
    if control_alive.is_some() || st_alive.is_some() {
        coord.toast(msg);
    }
}

/// Wire the Apply ZRAM Config button with a confirmation dialog and background Polkit call.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_apply_zram_button(
    apply_zram_btn: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    selected_size: &Rc<RefCell<String>>,
    selected_algo: &Rc<RefCell<String>>,
    status_lbl: &gtk4::Label,
    apply_status: &ZramStatusApplier,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let sel_sz = Rc::clone(selected_size);
    let sel_al = Rc::clone(selected_algo);
    let st_w = status_lbl.downgrade();
    let applier = Rc::clone(apply_status);

    apply_zram_btn.connect_clicked(move |btn| {
        if rt.read_only_mode {
            return;
        }
        let expr = sel_sz.borrow().clone();
        let algo = sel_al.borrow().clone();
        let expr_disp = sanitize_display_text(&expr, MAX_ZRAM_FIELD_CHARS);
        let algo_disp = sanitize_display_text(&algo, MAX_ZRAM_FIELD_CHARS);
        let heading = tr(loc, "应用 ZRAM 内存压缩配置？", "Apply ZRAM Configuration?");
        let body = match loc {
            UiLocale::ZhCn => format!(
                "将通过 Polkit 授权写入 /etc/systemd/zram-generator.conf（容量：{expr_disp}，算法：{algo_disp}），并自动备份原配置。是否继续？"
            ),
            UiLocale::EnUs => format!(
                "Requests Polkit authorization to update /etc/systemd/zram-generator.conf (size: {expr_disp}, algorithm: {algo_disp}) with automatic backup. Continue?"
            ),
        };
        let btn_w = btn.downgrade();
        let rt_run = rt.clone();
        let coord_run = coord_c.clone();
        let st_run = st_w.clone();
        let applier_run = Rc::clone(&applier);

        confirm_suggested(
            Some(btn),
            heading,
            &body,
            tr(loc, "授权应用", "Authorize & Apply"),
            loc,
            move || {
                if let Some(b) = btn_w.upgrade() {
                    b.set_sensitive(false);
                }
                if let Some(st) = st_run.upgrade() {
                    st.remove_css_class("error");
                    st.set_text(tr(
                        loc,
                        "正在请求系统鉴权并写入 ZRAM 配置…",
                        "Requesting Polkit authentication to apply ZRAM configuration...",
                    ));
                }

                let btn_done = btn_w.clone();
                let rt_done = rt_run.clone();
                let coord_done = coord_run.clone();
                let st_done = st_run.clone();
                let applier_done = Rc::clone(&applier_run);
                let expr_bg = expr.clone();
                let algo_bg = algo.clone();

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let res = apply_zram_config_via_polkit(&expr_bg, &algo_bg).map_err(|e| {
                                (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string())
                            });
                            let probed = probe_power_hardware_status();
                            let gen_ok = is_zram_generator_installed();
                            let devs = probe_active_zram_devices();
                            (res, probed, gen_ok, devs)
                        })
                        .await
                        .map_err(|e| e.to_string())
                    },
                    move |join_res| {
                        let btn_alive = btn_done.upgrade().map(|b| {
                            b.set_sensitive(!rt_done.read_only_mode);
                        });
                        let (res, probed, gen_ok, devs) = match join_res {
                            Ok(tuple) => tuple,
                            Err(err) => {
                                let msg = format_action_error(
                                    loc,
                                    "ZRAM 后台任务异常",
                                    "ZRAM task error",
                                    &err,
                                );
                                report_action_outcome(btn_alive, &st_done, &coord_done, true, &msg);
                                return;
                            }
                        };
                        applier_done(&probed, gen_ok, &devs);
                        let (is_err, msg) = match res {
                            Ok(()) => {
                                let text = if gen_ok {
                                    tr(
                                        loc,
                                        "已写入 /etc/systemd/zram-generator.conf 并触发重载。",
                                        "Applied /etc/systemd/zram-generator.conf and reloaded ZRAM.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已保存 /etc/systemd/zram-generator.conf，安装对应 ZRAM 生成器软件包后即可激活。",
                                        "Saved /etc/systemd/zram-generator.conf; install zram-generator to activate.",
                                    )
                                };
                                (false, text.to_string())
                            }
                            Err((true, _)) => (
                                false,
                                tr(
                                    loc,
                                    "已取消管理员鉴权，ZRAM 配置保持不变。",
                                    "Polkit authorization cancelled; ZRAM config unchanged.",
                                )
                                .to_string(),
                            ),
                            Err((false, err)) => (
                                true,
                                format_action_error(
                                    loc,
                                    "应用 ZRAM 配置失败",
                                    "Failed applying ZRAM config",
                                    &err,
                                ),
                            ),
                        };
                        report_action_outcome(btn_alive, &st_done, &coord_done, is_err, &msg);
                    },
                );
            },
            || {},
        );
    });
}

/// Wire Maintenance Guard switches (`systemd-oomd.service`, `fstrim.timer`) with confirmation.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_maintenance_switches(
    oomd_switch: gtk4::Switch,
    fstrim_switch: gtk4::Switch,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    updating_switches: &Rc<Cell<bool>>,
    status_lbl: &gtk4::Label,
    apply_status: &ZramStatusApplier,
    loc: UiLocale,
) {
    for (sw, unit, zh_name, en_name) in [
        (
            oomd_switch,
            "systemd-oomd.service",
            "内存溢出防卡死保护",
            "OOM Freeze Protection",
        ),
        (
            fstrim_switch,
            "fstrim.timer",
            "固态硬盘每周自动 TRIM",
            "Weekly SSD TRIM",
        ),
    ] {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard = Rc::clone(updating_switches);
        let st_w = status_lbl.downgrade();
        let applier = Rc::clone(apply_status);
        let unit_label = tr(loc, zh_name, en_name);

        sw.connect_state_set(move |sw_w, want| {
            if guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            let heading = match (want, loc) {
                (true, UiLocale::ZhCn) => format!("启用 {unit_label}？"),
                (false, UiLocale::ZhCn) => format!("停用 {unit_label}？"),
                (true, UiLocale::EnUs) => format!("Enable {unit_label}?"),
                (false, UiLocale::EnUs) => format!("Disable {unit_label}?"),
            };
            let body = match loc {
                UiLocale::ZhCn => format!("将通过 Polkit 管理员鉴权切换系统单元 {unit} 的运行与开机自启状态。是否继续？"),
                UiLocale::EnUs => format!("Requests Polkit authorization to toggle system unit {unit}. Continue?"),
            };
            let accept = if want {
                tr(loc, "授权启用", "Authorize & Enable")
            } else {
                tr(loc, "授权停用", "Authorize & Disable")
            };
            let sw_run = sw_w.downgrade();
            let sw_cancel = sw_w.downgrade();
            let guard_cancel = Rc::clone(&guard);
            let rt_run = rt.clone();
            let coord_run = coord_c.clone();
            let st_run = st_w.clone();
            let applier_run = Rc::clone(&applier);

            let do_toggle = move || {
                if let Some(sw) = sw_run.upgrade() {
                    sw.set_sensitive(false);
                }
                if let Some(st) = st_run.upgrade() {
                    st.remove_css_class("error");
                    st.set_text(&match loc {
                        UiLocale::ZhCn => format!("正在请求鉴权以切换 {unit}…"),
                        UiLocale::EnUs => format!("Requesting authentication to toggle {unit}..."),
                    });
                }

                let sw_done = sw_run.clone();
                let rt_done = rt_run.clone();
                let coord_done = coord_run.clone();
                let st_done = st_run.clone();
                let applier_done = Rc::clone(&applier_run);

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let res = toggle_system_maintenance_unit_via_polkit(unit, want).map_err(|e| {
                                (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string())
                            });
                            let probed = probe_power_hardware_status();
                            let gen_ok = is_zram_generator_installed();
                            let devs = probe_active_zram_devices();
                            (res, probed, gen_ok, devs)
                        })
                        .await
                        .map_err(|e| e.to_string())
                    },
                    move |join_res| {
                        let sw_alive = sw_done.upgrade().map(|sw| {
                            sw.set_sensitive(!rt_done.read_only_mode);
                        });
                        let (res, probed, gen_ok, devs) = match join_res {
                            Ok(tuple) => tuple,
                            Err(err) => {
                                let msg = format_action_error(
                                    loc,
                                    &format!("切换 {unit_label} 后台任务异常"),
                                    &format!("Maintenance task error for {unit_label}"),
                                    &err,
                                );
                                report_action_outcome(sw_alive, &st_done, &coord_done, true, &msg);
                                return;
                            }
                        };
                        applier_done(&probed, gen_ok, &devs);
                        let (is_err, msg) = match res {
                            Ok(()) => (
                                false,
                                match (want, loc) {
                                    (true, UiLocale::ZhCn) => format!("已开启 {unit_label}"),
                                    (false, UiLocale::ZhCn) => format!("已关闭 {unit_label}"),
                                    (true, UiLocale::EnUs) => format!("Enabled {unit_label}"),
                                    (false, UiLocale::EnUs) => format!("Disabled {unit_label}"),
                                },
                            ),
                            Err((true, _)) => (
                                false,
                                tr(
                                    loc,
                                    "已取消管理员鉴权，服务状态保持不变。",
                                    "Polkit authorization cancelled; maintenance unit unchanged.",
                                )
                                .to_string(),
                            ),
                            Err((false, err)) => (
                                true,
                                format_action_error(
                                    loc,
                                    &format!("切换 {unit_label} 失败"),
                                    &format!("Failed toggling {unit_label}"),
                                    &err,
                                ),
                            ),
                        };
                        report_action_outcome(sw_alive, &st_done, &coord_done, is_err, &msg);
                    },
                );
            };
            let on_cancel = move || {
                if let Some(sw) = sw_cancel.upgrade() {
                    guard_cancel.set(true);
                    sw.set_active(!want);
                    sw.set_state(!want);
                    guard_cancel.set(false);
                }
            };
            if want {
                confirm_suggested(Some(sw_w), &heading, &body, accept, loc, do_toggle, on_cancel);
            } else {
                confirm_destructive_with_cancel(
                    Some(sw_w),
                    &heading,
                    &body,
                    accept,
                    loc,
                    do_toggle,
                    on_cancel,
                );
            }
            glib::Propagation::Stop
        });
    }
}

#[cfg(test)]
mod tests {
    use niridesk_design::validate_single_language_copy;
    use niridesk_ipc::UiLocale;

    use super::{format_action_error, sanitize_display_text};

    #[test]
    fn sanitize_display_text_strips_all_17_bidi_chars_and_controls_after_whitespace() {
        let all_17 = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\
                      \u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\
                      \u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        assert_eq!(sanitize_display_text(&format!("{all_17}\r\n\t\x00\x07\x1b\x7f"), 64), "");
        assert_eq!(
            sanitize_display_text("  zstd\t\n\u{202E}\u{2060}\x1b\x00fast\r\n\u{FEFF}  ", 64),
            "zstd fast"
        );
        assert_eq!(sanitize_display_text("alpha beta", 7), "alpha…");
        assert_eq!(sanitize_display_text("abcdef", 1), "…");
        assert_eq!(sanitize_display_text("abcdef", 0), "");
        assert_eq!(sanitize_display_text("你好世界", 3), "你好…");
    }

    #[test]
    fn format_action_error_sanitizes_and_falls_back_cleanly() {
        for loc in UiLocale::ALL {
            let clean = format_action_error(
                loc,
                "应用 ZRAM 配置失败",
                "Failed applying ZRAM config",
                "\u{202E}\r\n\x07",
            );
            assert_eq!(validate_single_language_copy(loc, &clean), Ok(()));
        }
        assert_eq!(
            format_action_error(
                UiLocale::EnUs,
                "应用 ZRAM 配置失败",
                "Failed applying ZRAM config",
                "bad\n\u{2060}exit\x1b",
            ),
            "Failed applying ZRAM config: bad exit"
        );
    }
}
