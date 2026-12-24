//! Card `"appearance-rail-modules"` — Spatial Rail Modules, Clock/Lunar Formats, Control Ordering,
//! and Zero-Script Declarative Status Capsules (`$XDG_STATE_HOME/niridesk/rail-layout.json`).
//!
//! - **What this file owns**:
//!   - Clock format selector (`RailClockFormat::ALL`) and Chinese lunar toggle.
//!   - Five-island module visibility switches (`workspaces`, `running_apps`, `media`, `dots`, `tray`,
//!     `wireless_battery`, `perf_button`, `ai_button`).
//!   - Reorderable End Island control list (`↑`/`↓`) inside a collapsed disclosure.
//!   - Zero-script declarative status capsule list (`LocalTcpPort`, `SystemdUnit`, `SysfsThermal`,
//!     `FileText`, max 4) with curated quick-add presets and inline creator inside a disclosure.
//!   - Atomic backup-before-write persistence + `DaemonRequest::ReloadRailLayout` IPC broadcast.
//! - **Does NOT own**: `appearance.json` rail style/edge/telemetry (`shell_layout.rs`) or GTK4
//!   layer-shell rail rendering (`niridesk-shell`).
//! - **Safety invariants**:
//!   - Zero `Rc`/GTK-signal cycles (`glib::WeakRef` + `std::rc::Weak` inside closures).
//!   - All file I/O and IPC execute asynchronously off the GTK main thread via `spawn_scoped`.
//!   - All user-defined capsule labels/targets carry `.nd-user-content`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::os_convergence::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_DECLARATIVE_CAPSULES, RailClockFormat,
    RailLayoutConfig, default_rail_layout_path, is_valid_capsule_id, is_valid_systemd_unit,
    restore_rail_layout_baseline,
};

use crate::domains::{
    DomainCoordinator, build_disclosure, build_group_label, build_list, build_list_row,
    build_section_card, build_segmented, make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

type WeakFnSlot = Rc<RefCell<Option<Weak<dyn Fn()>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapsuleKindChoice {
    LocalPort,
    SystemdUnit,
    Thermal,
}

fn unique_capsule_id(label: &str, existing: &[DeclarativeStatusCapsule]) -> String {
    let mut out = String::new();
    for ch in label.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '-' || lower == '_' {
            out.push(lower);
        } else if lower.is_whitespace() && !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= 18 {
            break;
        }
    }
    let clean = out.trim_matches(|c| c == '_' || c == '-');
    let base = if clean.is_empty() || !is_valid_capsule_id(clean) {
        "cap".to_string()
    } else {
        clean.to_string()
    };
    if !existing.iter().any(|c| c.id == base) {
        return base;
    }
    for suffix in 2..=999 {
        let suffix_str = format!("_{suffix}");
        let max_base = 24usize.saturating_sub(suffix_str.len());
        let trimmed: String = base.chars().take(max_base).collect();
        let candidate = format!("{trimmed}{suffix_str}");
        if is_valid_capsule_id(&candidate) && !existing.iter().any(|c| c.id == candidate) {
            return candidate;
        }
    }
    format!("cap_{}", existing.len() + 1)
}

fn describe_probe(probe: &DeclarativeProbeKind, loc: UiLocale) -> String {
    match probe {
        DeclarativeProbeKind::LocalTcpPort { port } => match loc {
            UiLocale::ZhCn => format!("本地端口 {port}"),
            UiLocale::EnUs => format!("Loopback port {port}"),
        },
        DeclarativeProbeKind::SystemdUnit { unit, user_bus } => {
            let scope = if *user_bus {
                tr(loc, "用户", "user")
            } else {
                tr(loc, "系统", "system")
            };
            format!("{unit} ({scope})")
        }
        DeclarativeProbeKind::SysfsThermal { zone_name, warn_c } => {
            let zone = if zone_name.trim().is_empty() {
                tr(loc, "自动峰值", "auto peak")
            } else {
                zone_name.as_str()
            };
            match loc {
                UiLocale::ZhCn => format!("温度 {zone} · 告警 {warn_c}°"),
                UiLocale::EnUs => format!("Thermal {zone} · warn {warn_c}°"),
            }
        }
        DeclarativeProbeKind::FileText { path, .. } => path.clone(),
    }
}

fn make_toggle_row(
    title: &str,
    desc: Option<&str>,
    sensitive: bool,
) -> (gtk4::Widget, gtk4::Switch) {
    let lr = build_list_row(None, title, desc, false);
    if let Some(ref sub) = lr.subtitle {
        sub.set_wrap(true);
    }
    let sw = gtk4::Switch::builder()
        .valign(gtk4::Align::Center)
        .sensitive(sensitive)
        .build();
    set_pointer(&sw);
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[lr
        .title
        .upcast_ref()])]);
    lr.trailing.append(&sw);
    (lr.root, sw)
}

/// Build Domain 1 card `"appearance-rail-modules"` inside Sub-tab `"layout"`.
pub(super) fn build_rail_modules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "空间侧栏模块编排与声明式胶囊",
            "Spatial Rail Modules & Status Capsules",
        ),
        Some(tr(
            loc,
            "自定义时钟与农历格式、五岛模块启停、控制按钮顺序，以及零脚本安全状态胶囊。",
            "Configure clock and lunar formats, five-island module visibility, control button ordering, and zero-script declarative status capsules.",
        )),
    );

    let defaults_btn = make_pill_button(tr(loc, "恢复默认", "Defaults"), false);
    let restore_btn = make_pill_button(tr(loc, "回退备份", "Restore"), false);
    if runtime.read_only_mode {
        defaults_btn.set_sensitive(false);
        restore_btn.set_sensitive(false);
    }
    actions.append(&defaults_btn);
    actions.append(&restore_btn);

    let state = Rc::new(RefCell::new(RailLayoutConfig::default()));
    let updating = Rc::new(Cell::new(false));
    let ro = runtime.read_only_mode;

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取侧栏模块配置…",
        "Reading rail module configuration…",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);

    // 1. Clock Format & Lunar Toggle
    body.append(&build_group_label(tr(loc, "时钟与农历", "Clock & Lunar")));
    let clock_list = build_list();
    let clock_row = build_list_row(None, tr(loc, "时钟格式", "Clock Format"), None, false);
    let clock_opts: Vec<(RailClockFormat, &str, Option<&str>)> = RailClockFormat::ALL
        .iter()
        .map(|&fmt| (fmt, fmt.label(loc), None))
        .collect();
    let refresh_slot: WeakFnSlot = Rc::new(RefCell::new(None));

    // Persistence closure wired to every control
    let persist_cfg: Rc<dyn Fn(RailLayoutConfig, &'static str)> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let st_ref = Rc::clone(&state);
        let st_lbl_w = status_lbl.downgrade();
        let refresh_ref = Rc::clone(&refresh_slot);
        Rc::new(move |desired: RailLayoutConfig, ok_msg: &'static str| {
            if ro {
                return;
            }
            let clean = desired.sanitized();
            *st_ref.borrow_mut() = clean.clone();
            if let Some(cb) = refresh_ref.borrow().as_ref().and_then(Weak::upgrade) {
                cb();
            }
            let sock = rt.socket_path.clone();
            let cd_done = cd.clone();
            let lbl_done = st_lbl_w.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    let saved = tokio::task::spawn_blocking(move || {
                        clean.save_to(&default_rail_layout_path())
                    })
                    .await
                    .map_err(|e| format!("join error: {e}"))?
                    .map_err(|e| e.to_string())?;
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        IpcClient::send_oneshot(&sock, DaemonRequest::ReloadRailLayout),
                    )
                    .await;
                    Ok::<RailLayoutConfig, String>(saved)
                },
                move |res| {
                    if let Some(lbl) = lbl_done.upgrade() {
                        match res {
                            Ok(_) => {
                                lbl.set_text(ok_msg);
                                cd_done.toast(ok_msg);
                            }
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("保存侧栏模块配置失败：{err}"),
                                    UiLocale::EnUs => format!("Failed saving rail layout: {err}"),
                                };
                                lbl.set_text(&msg);
                                cd_done.toast(&msg);
                            }
                        }
                    }
                },
            );
        })
    };

    let clock_seg = {
        let st_ref = Rc::clone(&state);
        let upd_ref = Rc::clone(&updating);
        let persist_c = Rc::clone(&persist_cfg);
        build_segmented(&clock_opts, RailClockFormat::Standard24, move |fmt| {
            if ro || upd_ref.get() {
                return;
            }
            let mut next = st_ref.borrow().clone();
            next.clock_format = fmt;
            persist_c(
                next,
                tr(loc, "已更新侧栏时钟格式。", "Updated rail clock format."),
            );
        })
    };
    if ro {
        clock_seg.container.set_sensitive(false);
    }
    clock_row.trailing.append(&clock_seg.container);
    clock_list.append(&clock_row.root);

    let (lunar_row, lunar_sw) = make_toggle_row(
        tr(loc, "在时钟旁显示农历", "Show Chinese Lunar Date"),
        Some(tr(
            loc,
            "在竖栏底部、横栏时间与悬浮提示中附带农历与节气信息。",
            "Append compact lunar date markers alongside the rail clock and tooltip.",
        )),
        !ro,
    );
    clock_list.append(&lunar_row);
    body.append(&clock_list);

    // 2. Five-Island Module Visibility Switches
    body.append(&build_group_label(tr(
        loc,
        "五岛模块显示",
        "Island Modules",
    )));
    let mod_list = build_list();
    let (ws_row, ws_sw) = make_toggle_row(tr(loc, "工作区导航", "Workspaces"), None, !ro);
    let (apps_row, apps_sw) = make_toggle_row(tr(loc, "运行中应用栏", "Running Apps Dock"), None, !ro);
    let (media_row, media_sw) = make_toggle_row(tr(loc, "媒体灵动胶囊", "Media Capsule"), None, !ro);
    let (dots_row, dots_sw) = make_toggle_row(
        tr(loc, "状态微点（勿扰/静音/常亮）", "Activity Dots (DND / Mic / Awake)"),
        None,
        !ro,
    );
    let (tray_row, tray_sw) = make_toggle_row(tr(loc, "系统托盘图标", "System Tray Icons"), None, !ro);
    let (batt_row, batt_sw) = make_toggle_row(tr(loc, "无线外设电量", "Peripheral Battery"), None, !ro);
    let (perf_row, perf_sw) = make_toggle_row(tr(loc, "性能档位按钮", "Performance Mode Button"), None, !ro);
    let (ai_row, ai_sw) = make_toggle_row(tr(loc, "智能助手入口", "Assistant Drawer Button"), None, !ro);
    for r in [
        &ws_row, &apps_row, &media_row, &dots_row, &tray_row, &batt_row, &perf_row, &ai_row,
    ] {
        mod_list.append(r);
    }
    body.append(&mod_list);

    // 3. Reorderable End-Zone Control Buttons (collapsed by default)
    let order_list = build_list();
    let order_disclosure = build_disclosure(
        tr(loc, "控制区按钮顺序", "Controls Ordering"),
        Some(tr(loc, "6 项可排序", "6 slots")),
        false,
        &order_list,
    );
    body.append(&order_disclosure);

    // 4. Safe Declarative Status Capsules (collapsed by default)
    let cap_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let cap_list = build_list();
    cap_box.append(&cap_list);

    let add_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    add_bar.set_halign(gtk4::Align::Start);
    let kind_opts = [
        (CapsuleKindChoice::LocalPort, tr(loc, "端口", "Port"), None),
        (CapsuleKindChoice::SystemdUnit, tr(loc, "服务", "Unit"), None),
        (CapsuleKindChoice::Thermal, tr(loc, "温度", "Temp"), None),
    ];
    let selected_kind = Rc::new(Cell::new(CapsuleKindChoice::LocalPort));
    let kind_seg = {
        let k_ref = Rc::clone(&selected_kind);
        build_segmented(&kind_opts, CapsuleKindChoice::LocalPort, move |k| {
            k_ref.set(k);
        })
    };
    let label_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "短名", "Label"))
        .max_length(8)
        .width_chars(7)
        .sensitive(!ro)
        .build();
    let target_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "端口/服务名", "Port / unit"))
        .max_length(64)
        .width_chars(12)
        .sensitive(!ro)
        .build();
    let add_btn = make_pill_button(tr(loc, "添加", "Add"), true);
    add_btn.set_sensitive(!ro);
    add_bar.append(&kind_seg.container);
    add_bar.append(&label_entry);
    add_bar.append(&target_entry);
    add_bar.append(&add_btn);
    cap_box.append(&add_bar);

    let cap_hint = gtk4::Label::new(Some(tr(
        loc,
        "最多 4 枚，纯声明式只读探测（无脚本执行，间隔 5–300 秒，输出上限 128 字节）。",
        "Up to 4 read-only declarative probes (zero script execution, 5–300s interval, 128 B cap).",
    )));
    cap_hint.add_css_class("nd-caption");
    cap_hint.set_halign(gtk4::Align::Start);
    cap_hint.set_wrap(true);
    cap_box.append(&cap_hint);

    let cap_disclosure = build_disclosure(
        tr(loc, "自定义声明式状态胶囊", "Declarative Status Capsules"),
        Some(tr(loc, "最多 4 枚", "Max 4")),
        false,
        &cap_box,
    );
    body.append(&cap_disclosure);
    body.append(&status_lbl);

    // Wire boolean switches cleanly
    let wire_switch = |sw: &gtk4::Switch,
                       field: fn(&mut RailLayoutConfig, bool),
                       ok_zh: &'static str,
                       ok_en: &'static str| {
        let st_ref = Rc::clone(&state);
        let upd_ref = Rc::clone(&updating);
        let persist_c = Rc::clone(&persist_cfg);
        sw.connect_state_set(move |_, active| {
            if !ro && !upd_ref.get() {
                let mut next = st_ref.borrow().clone();
                field(&mut next, active);
                persist_c(next, tr(loc, ok_zh, ok_en));
            }
            glib::Propagation::Proceed
        });
    };
    wire_switch(&lunar_sw, |c, v| c.show_lunar_in_clock = v, "已更新农历显示。", "Updated lunar clock toggle.");
    wire_switch(&ws_sw, |c, v| c.show_workspaces = v, "已更新工作区模块。", "Updated workspaces module.");
    wire_switch(&apps_sw, |c, v| c.show_running_apps = v, "已更新应用栏模块。", "Updated running apps module.");
    wire_switch(&media_sw, |c, v| c.show_media_capsule = v, "已更新媒体胶囊。", "Updated media capsule.");
    wire_switch(&dots_sw, |c, v| c.show_activity_dots = v, "已更新状态微点。", "Updated activity dots.");
    wire_switch(&tray_sw, |c, v| c.show_tray = v, "已更新系统托盘。", "Updated tray visibility.");
    wire_switch(&batt_sw, |c, v| c.show_wireless_battery = v, "已更新外设电量。", "Updated peripheral battery.");
    wire_switch(&perf_sw, |c, v| c.show_perf_button = v, "已更新性能按钮。", "Updated perf mode button.");
    wire_switch(&ai_sw, |c, v| c.show_ai_button = v, "已更新助手按钮。", "Updated assistant button.");

    // Cycle-free UI refresh callback using WeakRefs for GTK widgets
    let refresh_ui: Rc<dyn Fn()> = {
        let st_ref = Rc::clone(&state);
        let upd_ref = Rc::clone(&updating);
        let persist_c = Rc::clone(&persist_cfg);
        let order_w = order_list.downgrade();
        let cap_w = cap_list.downgrade();
        let lunar_w = lunar_sw.downgrade();
        let ws_w = ws_sw.downgrade();
        let apps_w = apps_sw.downgrade();
        let media_w = media_sw.downgrade();
        let dots_w = dots_sw.downgrade();
        let tray_w = tray_sw.downgrade();
        let batt_w = batt_sw.downgrade();
        let perf_w = perf_sw.downgrade();
        let ai_w = ai_sw.downgrade();
        let clock_seg_c = clock_seg.clone();
        Rc::new(move || {
            let cfg = st_ref.borrow().clone();
            upd_ref.set(true);
            clock_seg_c.set_active(cfg.clock_format);
            let set_sw = |w: &glib::WeakRef<gtk4::Switch>, val: bool| {
                if let Some(sw) = w.upgrade() {
                    sw.set_active(val);
                    sw.set_state(val);
                }
            };
            set_sw(&lunar_w, cfg.show_lunar_in_clock);
            set_sw(&ws_w, cfg.show_workspaces);
            set_sw(&apps_w, cfg.show_running_apps);
            set_sw(&media_w, cfg.show_media_capsule);
            set_sw(&dots_w, cfg.show_activity_dots);
            set_sw(&tray_w, cfg.show_tray);
            set_sw(&batt_w, cfg.show_wireless_battery);
            set_sw(&perf_w, cfg.show_perf_button);
            set_sw(&ai_w, cfg.show_ai_button);
            upd_ref.set(false);

            if let Some(list) = order_w.upgrade() {
                while let Some(ch) = list.first_child() {
                    list.remove(&ch);
                }
                let len = cfg.end_controls_order.len();
                for (idx, slot) in cfg.end_controls_order.iter().copied().enumerate() {
                    let lr = build_list_row(None, slot.label(loc), None, false);
                    let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                    let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                    up_btn.add_css_class("nd-icon-btn");
                    up_btn.set_sensitive(!ro && idx > 0);
                    set_pointer(&up_btn);
                    let dn_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                    dn_btn.add_css_class("nd-icon-btn");
                    dn_btn.set_sensitive(!ro && idx + 1 < len);
                    set_pointer(&dn_btn);

                    {
                        let st_m = Rc::clone(&st_ref);
                        let p_m = Rc::clone(&persist_c);
                        up_btn.connect_clicked(move |_| {
                            let mut next = st_m.borrow().clone();
                            if idx > 0 && idx < next.end_controls_order.len() {
                                next.end_controls_order.swap(idx, idx - 1);
                                p_m(next, tr(loc, "已调整控制区顺序。", "Updated controls order."));
                            }
                        });
                    }
                    {
                        let st_m = Rc::clone(&st_ref);
                        let p_m = Rc::clone(&persist_c);
                        dn_btn.connect_clicked(move |_| {
                            let mut next = st_m.borrow().clone();
                            if idx + 1 < next.end_controls_order.len() {
                                next.end_controls_order.swap(idx, idx + 1);
                                p_m(next, tr(loc, "已调整控制区顺序。", "Updated controls order."));
                            }
                        });
                    }
                    btns.append(&up_btn);
                    btns.append(&dn_btn);
                    lr.trailing.append(&btns);
                    list.append(&lr.root);
                }
            }

            if let Some(list) = cap_w.upgrade() {
                while let Some(ch) = list.first_child() {
                    list.remove(&ch);
                }
                if cfg.capsules.is_empty() {
                    let empty = build_list_row(
                        None,
                        tr(loc, "尚未添加状态胶囊", "No custom capsules yet"),
                        Some(tr(
                            loc,
                            "可监控本地端口、系统服务或核心温度。",
                            "Monitor a local port, systemd unit, or thermal zone.",
                        )),
                        false,
                    );
                    list.append(&empty.root);
                } else {
                    for cap in &cfg.capsules {
                        let sub = describe_probe(&cap.probe, loc);
                        let lr = build_list_row(None, &cap.label, Some(&sub), false);
                        lr.title.add_css_class("nd-user-content");
                        if let Some(ref s_lbl) = lr.subtitle {
                            s_lbl.add_css_class("nd-user-content");
                        }
                        let cap_id = cap.id.clone();
                        let sw = gtk4::Switch::builder()
                            .active(cap.enabled)
                            .state(cap.enabled)
                            .valign(gtk4::Align::Center)
                            .sensitive(!ro)
                            .build();
                        set_pointer(&sw);
                        {
                            let st_m = Rc::clone(&st_ref);
                            let p_m = Rc::clone(&persist_c);
                            let id_c = cap_id.clone();
                            sw.connect_state_set(move |_, active| {
                                let mut next = st_m.borrow().clone();
                                if let Some(c) = next.capsules.iter_mut().find(|x| x.id == id_c) {
                                    c.enabled = active;
                                    p_m(next, tr(loc, "已更新胶囊状态。", "Updated capsule state."));
                                }
                                glib::Propagation::Proceed
                            });
                        }
                        let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
                        del_btn.add_css_class("nd-icon-btn");
                        del_btn.set_sensitive(!ro);
                        set_pointer(&del_btn);
                        {
                            let st_m = Rc::clone(&st_ref);
                            let p_m = Rc::clone(&persist_c);
                            del_btn.connect_clicked(move |_| {
                                let mut next = st_m.borrow().clone();
                                next.capsules.retain(|x| x.id != cap_id);
                                p_m(next, tr(loc, "已移除状态胶囊。", "Removed status capsule."));
                            });
                        }
                        lr.trailing.append(&sw);
                        lr.trailing.append(&del_btn);
                        list.append(&lr.root);
                    }
                }
            }
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::downgrade(&refresh_ui));

    // Add button handler with strict input validation
    {
        let st_ref = Rc::clone(&state);
        let persist_c = Rc::clone(&persist_cfg);
        let kind_ref = Rc::clone(&selected_kind);
        let lbl_e = label_entry.clone();
        let tgt_e = target_entry.clone();
        let st_lbl_c = status_lbl.clone();
        add_btn.connect_clicked(move |_| {
            let mut next = st_ref.borrow().clone();
            if next.capsules.len() >= MAX_DECLARATIVE_CAPSULES {
                st_lbl_c.set_text(tr(
                    loc,
                    "最多只能添加 4 枚状态胶囊。",
                    "Maximum of 4 custom capsules reached.",
                ));
                return;
            }
            let label = lbl_e.text().trim().to_string();
            let raw_tgt = tgt_e.text().trim().to_string();
            if label.is_empty() {
                st_lbl_c.set_text(tr(loc, "请输入胶囊短名。", "Please enter a short label."));
                return;
            }
            let probe = match kind_ref.get() {
                CapsuleKindChoice::LocalPort => match raw_tgt.parse::<u16>() {
                    Ok(p) if p > 0 => DeclarativeProbeKind::LocalTcpPort { port: p },
                    _ => {
                        st_lbl_c.set_text(tr(
                            loc,
                            "请输入有效端口（1–65535）。",
                            "Enter a valid port (1–65535).",
                        ));
                        return;
                    }
                },
                CapsuleKindChoice::SystemdUnit => {
                    if !is_valid_systemd_unit(&raw_tgt) {
                        st_lbl_c.set_text(tr(
                            loc,
                            "服务名格式无效。",
                            "Invalid systemd unit name.",
                        ));
                        return;
                    }
                    DeclarativeProbeKind::SystemdUnit {
                        unit: raw_tgt,
                        user_bus: false,
                    }
                }
                CapsuleKindChoice::Thermal => DeclarativeProbeKind::SysfsThermal {
                    zone_name: raw_tgt,
                    warn_c: 85,
                },
            };
            let id = unique_capsule_id(&label, &next.capsules);
            next.capsules.push(DeclarativeStatusCapsule {
                id,
                label,
                enabled: true,
                interval_secs: 15,
                hide_when_inactive: false,
                probe,
            });
            lbl_e.set_text("");
            tgt_e.set_text("");
            persist_c(next, tr(loc, "已添加声明式状态胶囊。", "Added declarative status capsule."));
        });
    }

    // Defaults & Restore handlers
    {
        let persist_c = Rc::clone(&persist_cfg);
        defaults_btn.connect_clicked(move |_| {
            persist_c(
                RailLayoutConfig::default(),
                tr(loc, "已恢复默认侧栏模块布局。", "Restored default rail layout."),
            );
        });
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let st_ref = Rc::clone(&state);
        let refresh_c = Rc::clone(&refresh_ui);
        let st_lbl_c = status_lbl.clone();
        restore_btn.connect_clicked(move |_| {
            if ro {
                return;
            }
            let sock = rt.socket_path.clone();
            let cd_done = cd.clone();
            let st_done = Rc::clone(&st_ref);
            let rf_done = Rc::clone(&refresh_c);
            let lbl_done = st_lbl_c.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    let out = tokio::task::spawn_blocking(move || {
                        restore_rail_layout_baseline(&default_rail_layout_path())
                    })
                    .await
                    .map_err(|e| format!("join error: {e}"))?
                    .map_err(|e| e.to_string())?;
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        IpcClient::send_oneshot(&sock, DaemonRequest::ReloadRailLayout),
                    )
                    .await;
                    Ok::<(RailLayoutConfig, bool), String>(out)
                },
                move |res| match res {
                    Ok((cfg, from_bak)) => {
                        *st_done.borrow_mut() = cfg;
                        rf_done();
                        let msg = if from_bak {
                            tr(loc, "已从快照备份恢复侧栏布局。", "Restored rail layout from backup.")
                        } else {
                            tr(loc, "暂无备份，已恢复默认布局。", "No backup found; defaults applied.")
                        };
                        lbl_done.set_text(msg);
                        cd_done.toast(msg);
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("回退侧栏布局失败：{err}"),
                            UiLocale::EnUs => format!("Failed restoring rail layout: {err}"),
                        };
                        lbl_done.set_text(&msg);
                        cd_done.toast(&msg);
                    }
                },
            );
        });
    }

    // Initial background load
    {
        let st_done = Rc::clone(&state);
        let rf_done = Rc::clone(&refresh_ui);
        let lbl_done = status_lbl.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    RailLayoutConfig::load_from(&default_rail_layout_path())
                })
                .await
                .unwrap_or_default()
            },
            move |cfg| {
                *st_done.borrow_mut() = cfg;
                rf_done();
                lbl_done.set_text(tr(
                    loc,
                    "变更即时保存并同步至 GTK 与光学舞台侧栏。",
                    "Changes save atomically and sync live to GTK and Stage rails.",
                ));
            },
        );
    }

    let _ = refresh_ui;
    card
}
