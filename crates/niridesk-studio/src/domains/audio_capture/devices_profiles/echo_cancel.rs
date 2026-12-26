//! Domain 4 Card 3 (`"audio-echo-cancel"`): PipeWire built-in WebRTC echo cancellation /
//! noise suppression drop-in manager and read-only `EasyEffects` compatibility detection.
//!
//! - **Owns**: `format_echo_cancel_badge`, `format_easyeffects_badge`, `sanitize_canonical_text`,
//!   and `build_echo_cancel_card`.
//! - **Does NOT own**: Device routing (`routing_card`) or card profile/codec switching
//!   (`card_profiles`).
//! - **Safety & lifecycle**: Every signal/async closure captures `glib::WeakRef` handles so no
//!   strong widget reference cycle retains the card; displayed paths and error toasts pass through
//!   [`sanitize_canonical_text`] (canonical 17-char invisible/Bidi/BOM/ZWSP + C0/C1/DEL stripping)
//!   while the raw path is kept exclusively for clipboard copy.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus, apply_echo_cancel_guard,
    default_echo_cancel_conf_path, probe_echo_cancel_status,
};

use super::super::{AudioDomainShared, build_icon_pill, set_switch_pointer};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_list_row, build_section_card,
    make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

const PATH_DISPLAY_MAX_CHARS: usize = 512;
const ERROR_DISPLAY_MAX_CHARS: usize = 200;

/// Sanitize untrusted display text using the canonical 17-char invisible/Bidi/BOM/ZWSP set plus
/// C0/C1/DEL controls, collapsing whitespace before `is_control()` and capping length with `'…'`.
pub(super) fn sanitize_canonical_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut len, mut prev_ws, mut cut) = (0_usize, true, false);
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            prev_ws = true;
            continue;
        }
        if c.is_control()
            || matches!(
                c,
                '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
                    | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
            )
        {
            continue;
        }
        let sp = prev_ws && !out.is_empty();
        if len.saturating_add(usize::from(sp) + 1) > max_chars {
            cut = true;
            break;
        }
        if sp {
            out.push(' ');
            len += 1;
        }
        out.push(c);
        len += 1;
        prev_ws = false;
    }
    if cut {
        while len >= max_chars && out.pop().is_some() {
            len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

pub(in crate::domains::audio_capture) fn format_echo_cancel_badge(
    st: &EchoCancelStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if !st.is_supported() {
        (BadgeKind::Warn, tr(loc, "模块缺失", "Module Missing"))
    } else if st.conf_installed && st.runtime_node_active {
        (BadgeKind::Ok, tr(loc, "已启用 · 运行中", "Active"))
    } else if st.conf_installed {
        (BadgeKind::Accent, tr(loc, "已配置 · 待重载", "Configured · Reload Pending"))
    } else {
        (BadgeKind::Neutral, tr(loc, "未启用", "Disabled"))
    }
}

pub(in crate::domains::audio_capture) fn format_easyeffects_badge(
    ee: &EasyEffectsStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if ee.running {
        (BadgeKind::Ok, tr(loc, "EasyEffects 运行中", "EasyEffects Running"))
    } else if ee.installed {
        (BadgeKind::Neutral, tr(loc, "EasyEffects 已安装", "EasyEffects Installed"))
    } else {
        (BadgeKind::Neutral, tr(loc, "未安装 EasyEffects", "EasyEffects Not Installed"))
    }
}

pub(in crate::domains::audio_capture) fn build_echo_cancel_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "PipeWire 原生降噪与回声消除",
            "PipeWire Built-in Echo Cancellation & Noise Suppression",
        ),
        Some(tr(
            loc,
            "使用 PipeWire 内置 WebRTC 声学处理模块消除环境底噪与扬声器回声，无需任何第三方依赖或额外后台。",
            "Use PipeWire's native WebRTC AEC module for microphone noise suppression and echo cancellation with zero external dependencies.",
        )),
    );

    let status_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    status_badge.add_css_class("nd-badge");
    let main_switch = gtk4::Switch::new();
    main_switch.set_valign(gtk4::Align::Center);
    main_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "PipeWire 降噪与回声消除开关",
        "PipeWire echo-cancel and noise suppression switch",
    ))]);
    set_switch_pointer(&main_switch);
    if runtime.read_only_mode {
        main_switch.set_sensitive(false);
        main_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    actions.append(&status_badge);
    actions.append(&main_switch);

    // WebRTC DSP tuning toggles (progressive disclosure: collapsed by default)
    let opts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let apply_btn = make_pill_button(
        tr(loc, "应用并重载 PipeWire", "Apply & Reload PipeWire"),
        false,
    );
    if runtime.read_only_mode {
        apply_btn.set_sensitive(false);
    }

    let make_opt_check = |label_zh: &'static str, label_en: &'static str, init: bool| {
        let chk = gtk4::CheckButton::with_label(tr(loc, label_zh, label_en));
        chk.set_active(init);
        set_pointer(&chk);
        chk
    };
    let chk_ns = make_opt_check("背景噪声抑制 (消除风扇与键盘底噪)", "Background Noise Suppression", true);
    let chk_monitor = make_opt_check(
        "监听主输出防回声 (不额外增加虚拟扬声器)",
        "Monitor Default Output (Avoid Duplicate Sink)",
        true,
    );
    let chk_agc = make_opt_check("自动麦克风增益均衡", "Automatic Gain Control", true);
    let chk_hpf_vad = make_opt_check("高通低频滤波与人声活动检测", "High-Pass Filter & Voice Detection", true);

    let checks_grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(14)
        .row_spacing(6)
        .hexpand(true)
        .build();
    for chk in [&chk_ns, &chk_monitor, &chk_agc, &chk_hpf_vad] {
        let fbc = gtk4::FlowBoxChild::new();
        fbc.set_focusable(false);
        fbc.set_child(Some(chk));
        checks_grid.insert(&fbc, -1);
    }
    opts_box.append(&checks_grid);

    let conf_path_text: Rc<RefCell<String>> = Rc::new(RefCell::new(
        default_echo_cancel_conf_path().display().to_string(),
    ));
    let conf_path_lbl = gtk4::Label::new(Some(&format!(
        "{} {}",
        tr(loc, "独立配置文件：", "Drop-in path:"),
        sanitize_canonical_text(&conf_path_text.borrow(), PATH_DISPLAY_MAX_CHARS)
    )));
    conf_path_lbl.add_css_class("nd-caption");
    conf_path_lbl.add_css_class("nd-tabular");
    conf_path_lbl.add_css_class("nd-user-content");
    conf_path_lbl.set_halign(gtk4::Align::Fill);
    conf_path_lbl.set_hexpand(true);
    conf_path_lbl.set_xalign(0.0);
    conf_path_lbl.set_single_line_mode(true);
    conf_path_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
    conf_path_lbl.set_width_chars(1);

    let copy_path_btn = build_icon_pill(
        "edit-copy-symbolic",
        "edit-copy-symbolic",
        tr(loc, "复制配置文件路径", "Copy drop-in path"),
    );
    {
        let path_ref = Rc::clone(&conf_path_text);
        let coord_c = coord.clone();
        copy_path_btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&path_ref.borrow());
            }
            coord_c.toast(tr(loc, "已复制配置文件路径。", "Copied drop-in path."));
        });
    }

    let path_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    path_row.append(&conf_path_lbl);
    path_row.append(&copy_path_btn);
    path_row.append(&apply_btn);
    opts_box.append(&path_row);

    let opts_disclosure = build_disclosure(
        tr(loc, "WebRTC 声学处理参数", "WebRTC Processing Options"),
        None,
        false,
        &opts_box,
    );
    body.append(&opts_disclosure);

    // EasyEffects read-only compatibility row (single calm list row, no nested subcard)
    let ee_list = build_list();
    let ee_row = build_list_row(
        Some("audio-x-generic-symbolic"),
        tr(
            loc,
            "EasyEffects 兼容检测（只读）",
            "EasyEffects Detection (Read-Only)",
        ),
        Some(tr(
            loc,
            "检测系统中是否安装了第三方 EasyEffects，避免双重降噪导致人声失真。",
            "Detects whether third-party EasyEffects is installed or running to avoid double noise suppression.",
        )),
        false,
    );
    let ee_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    ee_badge.add_css_class("nd-badge");
    ee_row.trailing.append(&ee_badge);
    ee_list.append(&ee_row.root);
    body.append(&ee_list);
    let ee_desc_weak = ee_row.subtitle.as_ref().map(|l| l.downgrade());

    let suppress_sw = Rc::new(Cell::new(false));
    let render_status = {
        let (sb_w, sw_w) = (status_badge.downgrade(), main_switch.downgrade());
        let sup = Rc::clone(&suppress_sw);
        let (ns_weak, mon_weak) = (chk_ns.downgrade(), chk_monitor.downgrade());
        let (agc_weak, hv_weak) = (chk_agc.downgrade(), chk_hpf_vad.downgrade());
        let (grid_weak, app_weak) = (checks_grid.downgrade(), apply_btn.downgrade());
        let (eb_w, ed_w) = (ee_badge.downgrade(), ee_desc_weak);
        let path_weak = conf_path_lbl.downgrade();
        let path_txt = Rc::clone(&conf_path_text);
        let ro_mode = runtime.read_only_mode;

        Rc::new(move |st: &EchoCancelStatus| {
            let (Some(sb), Some(sw), Some(ns_w), Some(mon_w), Some(agc_w)) = (
                sb_w.upgrade(), sw_w.upgrade(), ns_weak.upgrade(), mon_weak.upgrade(), agc_weak.upgrade(),
            ) else { return; };
            let (Some(hv_w), Some(grid_w), Some(app_btn), Some(eb), Some(path_w)) = (
                hv_weak.upgrade(), grid_weak.upgrade(), app_weak.upgrade(), eb_w.upgrade(), path_weak.upgrade(),
            ) else { return; };
            sup.set(true);
            sw.set_active(st.conf_installed);
            ns_w.set_active(st.options.noise_suppression);
            mon_w.set_active(st.options.monitor_mode);
            agc_w.set_active(st.options.gain_control);
            hv_w.set_active(st.options.high_pass_filter || st.options.voice_detection);
            sup.set(false);

            let supported = st.is_supported();
            let controls_ok = !ro_mode && supported;
            sw.set_sensitive(controls_ok);
            grid_w.set_sensitive(controls_ok);
            if !supported {
                let miss_tip = tr(
                    loc,
                    "当前系统未检测到 PipeWire echo-cancel / WebRTC 模块，相关开关已禁用。",
                    "PipeWire echo-cancel / WebRTC module was not detected; controls are disabled.",
                );
                sw.set_tooltip_text(Some(miss_tip));
                grid_w.set_tooltip_text(Some(miss_tip));
            } else {
                sw.set_tooltip_text(None);
                grid_w.set_tooltip_text(None);
            }

            let (kind, b_txt) = format_echo_cancel_badge(st, loc);
            set_badge_state(&sb, kind, b_txt);
            app_btn.set_sensitive(controls_ok && st.conf_installed);
            let raw_path = st.conf_path.display().to_string();
            let safe_path = sanitize_canonical_text(&raw_path, PATH_DISPLAY_MAX_CHARS);
            *path_txt.borrow_mut() = raw_path;
            path_w.set_text(&format!("{} {safe_path}", tr(loc, "独立配置文件：", "Drop-in path:")));
            path_w.set_tooltip_text(Some(&safe_path));

            let (ee_kind, ee_txt) = format_easyeffects_badge(&st.easyeffects, loc);
            set_badge_state(&eb, ee_kind, ee_txt);
            let ee_msg = if st.easyeffects.running && st.conf_installed {
                tr(
                    loc,
                    "EasyEffects 当前也在运行；建议只保留一种麦克风降噪方案以获得更清晰音质。",
                    "EasyEffects is also running; consider keeping only one active denoiser to preserve voice clarity.",
                )
            } else if st.easyeffects.installed {
                tr(
                    loc,
                    "已检测到 EasyEffects，当前无需改动即可与本机原生模块各自独立存在。",
                    "EasyEffects is installed; it stays isolated and untouched by NiriDesk's PipeWire drop-in.",
                )
            } else {
                tr(
                    loc,
                    "未检测到 EasyEffects，直接使用 PipeWire 原生 WebRTC 降噪与回声消除即可。",
                    "EasyEffects is not installed; PipeWire's built-in WebRTC engine handles noise suppression directly.",
                )
            };
            if let Some(ed) = ed_w.as_ref().and_then(glib::WeakRef::upgrade) {
                ed.set_text(ee_msg);
                ed.set_tooltip_text(Some(ee_msg));
            }
        })
    };

    if !runtime.read_only_mode {
        let rt_init = runtime.clone();
        let render_init = Rc::clone(&render_status);
        coord.spawn_scoped(&rt_init, probe_echo_cancel_status(), move |st| {
            render_init(&st);
        });
    } else {
        set_badge_state(&status_badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
        set_badge_state(&ee_badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
    }

    let collect_opts = {
        let (ns_w, mon_w) = (chk_ns.downgrade(), chk_monitor.downgrade());
        let (agc_w, hv_w) = (chk_agc.downgrade(), chk_hpf_vad.downgrade());
        Rc::new(move || {
            let hv_on = hv_w.upgrade()?.is_active();
            Some(EchoCancelOptions {
                noise_suppression: ns_w.upgrade()?.is_active(),
                gain_control: agc_w.upgrade()?.is_active(),
                high_pass_filter: hv_on,
                voice_detection: hv_on,
                monitor_mode: mon_w.upgrade()?.is_active(),
            })
        })
    };

    let run_apply = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let render_fn = Rc::clone(&render_status);
        let (sw_w, app_w) = (main_switch.downgrade(), apply_btn.downgrade());
        let opts_fn = Rc::clone(&collect_opts);

        Rc::new(move |enable: bool| {
            if rt.read_only_mode {
                return;
            }
            let Some(opts) = opts_fn() else {
                return;
            };
            if let Some(sw) = sw_w.upgrade() {
                sw.set_sensitive(false);
            }
            if let Some(app) = app_w.upgrade() {
                app.set_sensitive(false);
            }
            let render_done = Rc::clone(&render_fn);
            let cd = coord_c.clone();
            let sh = shared_c.clone();
            let audio_c = rt.audio.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = apply_echo_cancel_guard(enable, opts)
                        .await
                        .map_err(|e| e.to_string());
                    let st = probe_echo_cancel_status().await;
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, st, snap)
                },
                move |(res, st, snap_opt)| {
                    render_done(&st);
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    match res {
                        Ok(outcome) => {
                            let msg = match (outcome.enabled, outcome.service_restarted) {
                                (true, true) => tr(
                                    loc,
                                    "已启用 PipeWire 降噪与回声消除并重载服务。",
                                    "Enabled PipeWire noise suppression and reloaded pipewire.service.",
                                ),
                                (true, false) => tr(
                                    loc,
                                    "已保存 PipeWire 降噪配置；未检测到 systemd 用户会话，重新登录或重启 PipeWire 后生效。",
                                    "Saved PipeWire echo-cancel drop-in; systemd user session unavailable, restart PipeWire to apply.",
                                ),
                                (false, true) => tr(
                                    loc,
                                    "已关闭 PipeWire 降噪与回声消除并重载服务。",
                                    "Disabled PipeWire echo-cancel drop-in and reloaded pipewire.service.",
                                ),
                                (false, false) => tr(
                                    loc,
                                    "已移除 PipeWire 降噪配置文件。",
                                    "Removed PipeWire echo-cancel drop-in configuration.",
                                ),
                            };
                            cd.toast(msg);
                        }
                        Err(err) => {
                            // Keep `render_done(&st)` authoritative so switch/apply states reflect
                            // actual disk state even on partial failures.
                            let safe_err = sanitize_canonical_text(&err, ERROR_DISPLAY_MAX_CHARS);
                            cd.toast(&match (loc, safe_err.is_empty()) {
                                (UiLocale::ZhCn, true) => "更新降噪配置失败：未知错误".to_string(),
                                (UiLocale::ZhCn, false) => format!("更新降噪配置失败：{safe_err}"),
                                (UiLocale::EnUs, true) => "Failed updating echo-cancel config: unknown error".to_string(),
                                (UiLocale::EnUs, false) => format!("Failed updating echo-cancel config: {safe_err}"),
                            });
                        }
                    }
                },
            );
        })
    };

    {
        let sup = Rc::clone(&suppress_sw);
        let rt = runtime.clone();
        let apply_fn = Rc::clone(&run_apply);
        main_switch.connect_state_set(move |sw, active| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            let heading = if active {
                tr(loc, "启用降噪并重载 PipeWire", "Enable Echo-Cancel & Reload PipeWire")
            } else {
                tr(loc, "关闭降噪并重载 PipeWire", "Disable Echo-Cancel & Reload PipeWire")
            };
            let body = tr(
                loc,
                "应用 PipeWire 独立降噪配置将重启 pipewire.service，当前音频播放与通话会短暂中断 1–2 秒。",
                "Applying the PipeWire echo-cancel drop-in restarts pipewire.service and briefly interrupts active audio for 1-2 seconds.",
            );
            let accept = tr(loc, "应用并重载", "Apply & Reload");
            let apply_cf = Rc::clone(&apply_fn);
            crate::domains::confirm_action(Some(sw), heading, body, accept, move || {
                apply_cf(active);
            });
            glib::Propagation::Stop
        });
    }

    {
        let sw_w = main_switch.downgrade();
        let apply_fn = Rc::clone(&run_apply);
        apply_btn.connect_clicked(move |_| {
            if sw_w.upgrade().is_some_and(|sw| sw.is_active()) {
                apply_fn(true);
            }
        });
    }

    card
}
