//! Hit-target key dispatcher resolving localized rich tooltip copy for every `niridesk-stage-rail`
//! button, telemetry cell, workspace pill, running app, tray icon, and custom capsule.
//!
//! - **Owns**: `resolve_stage_rail_tooltip_rich` and test-only `resolve_stage_rail_tooltip`.
//! - **Does NOT own**: Layer-Shell window lifecycle (`surface`) or app/tray identity matching
//!   (`identity`).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::gregorian_to_lunar;

use super::super::status_pills::summarize_rail_wireless_battery;
use super::identity::{RailTooltipCopy, resolve_running_app_identity, resolve_tray_item_identity};
use super::surface::format_rate_short;
use crate::state::{ShellModel, local_clock_parts, month_en_short, weekday_short};

fn finite_pct(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 }
}

fn finite_temp_label(raw: Option<f32>, loc: UiLocale) -> String {
    match raw.filter(|c| c.is_finite() && *c > -40.0 && *c < 150.0) {
        Some(c) => format!("{c:.0}°C"),
        None => tr(loc, "无温度传感器", "No temp sensor").to_string(),
    }
}

/// Resolve structured rich tooltip identity for any Stage rail hit-target key.
pub(crate) fn resolve_stage_rail_tooltip_rich(
    model: &ShellModel,
    target: &str,
) -> Option<RailTooltipCopy> {
    let loc = model.locale();
    match target {
        "launcher" => Some(RailTooltipCopy::new(
            tr(loc, "Omni-Ray 搜索启动器", "Omni-Ray Launcher"),
            None,
            Some(
                tr(
                    loc,
                    "Mod+Space · 右键打开 Studio",
                    "Mod+Space · Right-click Studio",
                )
                .to_string(),
            ),
        )),
        "clock" => {
            let (y, m, d, dow, _, _) = local_clock_parts();
            let wd = weekday_short(dow, loc);
            match loc {
                UiLocale::ZhCn => {
                    let lunar = gregorian_to_lunar(y, m, d)
                        .map(|l| format!("农历{}{} · ", l.month_name, l.day_name))
                        .unwrap_or_default();
                    Some(RailTooltipCopy::new(
                        format!("{m:02}月{d:02}日 {wd}"),
                        None,
                        Some(format!("{lunar}日历与通知 (Mod+N)")),
                    ))
                }
                UiLocale::EnUs => Some(RailTooltipCopy::new(
                    format!("{wd}, {} {d:02}", month_en_short(m)),
                    None,
                    Some("Calendar & Notifications (Mod+N)".to_string()),
                )),
            }
        }
        "recording" => Some(RailTooltipCopy::new(
            tr(loc, "屏幕录制进行中", "Screen recording active"),
            None,
            Some(tr(loc, "点击停止录制", "Click to stop").to_string()),
        )),
        "cast" => {
            let count = model.niri.casts.values().filter(|c| c.is_active).count();
            let is_dyn = model
                .niri
                .casts
                .values()
                .any(|c| c.is_active && c.is_dynamic_target);
            let primary = match (loc, is_dyn) {
                (UiLocale::ZhCn, true) => format!("活跃投屏 {count} 路（动态目标）"),
                (UiLocale::ZhCn, false) => format!("活跃投屏 {count} 路（固定目标）"),
                (UiLocale::EnUs, true) => format!("{count} active cast(s) (dynamic)"),
                (UiLocale::EnUs, false) => format!("{count} active cast(s) (fixed)"),
            };
            let hint = tr(
                loc,
                "点击管理或切换投屏目标",
                "Click to manage or switch target",
            );
            Some(RailTooltipCopy::new(primary, None, Some(hint.to_string())))
        }
        "telem_cpu" | "telem_sys" => {
            if let Some(t) = model.telemetry.as_ref() {
                let pct = finite_pct(t.cpu.usage_percent);
                let temp = finite_temp_label(t.cpu.package_temp_c, loc);
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("处理器占用 {pct:.0}%"),
                        None,
                        Some(format!("{temp} · 点击打开性能面板")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("CPU {pct:.0}%"),
                        None,
                        Some(format!("{temp} · Click for Studio")),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "处理器监控", "CPU Monitor"),
                    None,
                    Some(tr(loc, "点击打开性能面板", "Click for Studio").to_string()),
                ))
            }
        }
        "telem_gpu" => {
            if let Some(g) = model.telemetry.as_ref().and_then(|t| t.primary_gpu()) {
                let pct = g.usage_percent().map_or_else(|| "—".into(), |v| format!("{v:.0}%"));
                let temp = finite_temp_label(g.pkg_temp_c, loc);
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("显卡占用 {pct}"),
                        None,
                        Some(format!("{temp} · 点击打开性能面板")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("GPU {pct}"),
                        None,
                        Some(format!("{temp} · Click for Studio")),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "显卡监控", "GPU Monitor"),
                    None,
                    Some(tr(loc, "点击打开性能面板", "Click for Studio").to_string()),
                ))
            }
        }
        "telem_mem" => {
            if let Some(t) = model.telemetry.as_ref() {
                let pct = finite_pct(t.memory.usage_percent);
                let used = t.memory.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let total = t.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let temp = finite_temp_label(t.memory_temp_c(), loc);
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("内存 {pct:.0}%"),
                        None,
                        Some(format!(
                            "{used:.1}GiB / {total:.1}GiB · {temp} · 点击打开性能面板"
                        )),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("Memory {pct:.0}%"),
                        None,
                        Some(format!(
                            "{used:.1} GiB / {total:.1} GiB · {temp} · Click for Studio"
                        )),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "内存监控", "Memory Monitor"),
                    None,
                    Some(tr(loc, "点击打开性能面板", "Click for Studio").to_string()),
                ))
            }
        }
        "telem_net" => {
            if let Some(t) = model.telemetry.as_ref() {
                let rx = format_rate_short(t.network.rx_bytes_per_sec);
                let tx = format_rate_short(t.network.tx_bytes_per_sec);
                let ip = t
                    .network
                    .ipv4
                    .as_deref()
                    .map(|ip| format!(" · {ip}"))
                    .unwrap_or_default();
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        "网络监控",
                        None,
                        Some(format!("下行 {rx} · 上行 {tx}{ip}")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        "Network",
                        None,
                        Some(format!("Down {rx} · Up {tx}{ip}")),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "网络监控", "Network Monitor"),
                    None,
                    Some(tr(loc, "点击打开网络设置", "Click for Studio").to_string()),
                ))
            }
        }
        "vol" => {
            let pct = model.snapshot.audio_volume_percent;
            Some(if model.snapshot.audio_muted {
                RailTooltipCopy::new(
                    tr(loc, "音频已静音", "Audio Muted"),
                    None,
                    Some(
                        tr(
                            loc,
                            "左键混音 · 中键取消静音 · 滚轮调节",
                            "Click Mixer · Middle-click Unmute · Scroll",
                        )
                        .to_string(),
                    ),
                )
            } else {
                match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("系统音量 {pct}%"),
                        None,
                        Some("左键混音 · 中键静音 · 滚轮调节".to_string()),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("Volume {pct}%"),
                        None,
                        Some("Click Mixer · Middle-click Mute · Scroll".to_string()),
                    ),
                }
            })
        }
        "net" => Some(match model.network_status.as_ref() {
            Some(st) if !st.connected => RailTooltipCopy::new(
                tr(loc, "网络未连接", "Network Offline"),
                None,
                Some(tr(loc, "点击管理网络", "Click to manage").to_string()),
            ),
            Some(st) => {
                if let Some(ref ssid) = st.active_ssid
                    && !ssid.trim().is_empty()
                {
                    RailTooltipCopy::new(
                        tr(loc, "无线网络", "Wi-Fi"),
                        None,
                        Some(ssid.trim().to_string()),
                    )
                } else {
                    RailTooltipCopy::new(
                        tr(loc, "有线网络已连接", "Wired Network Connected"),
                        None,
                        Some(tr(loc, "点击管理网络", "Click to manage").to_string()),
                    )
                }
            }
            None => RailTooltipCopy::new(
                tr(loc, "网络连接", "Network"),
                None,
                Some(tr(loc, "点击管理网络", "Click to manage").to_string()),
            ),
        }),
        "bt" => {
            let enabled = model.bluetooth.powered() == Some(true);
            let connected: Vec<&str> = model
                .bluetooth
                .devices
                .iter()
                .filter(|d| d.connected)
                .map(|d| d.name.as_str())
                .collect();
            Some(if !enabled {
                RailTooltipCopy::new(
                    if model.bluetooth.powered().is_none() {
                        tr(loc, "蓝牙状态未知", "Bluetooth unavailable")
                    } else {
                        tr(loc, "蓝牙已关闭", "Bluetooth Off")
                    },
                    None,
                    Some(tr(loc, "点击管理", "Click to manage").to_string()),
                )
            } else if connected.is_empty() {
                RailTooltipCopy::new(
                    tr(loc, "蓝牙已开启", "Bluetooth On"),
                    None,
                    Some(tr(loc, "点击管理", "Click to manage").to_string()),
                )
            } else {
                let joined = connected
                    .into_iter()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(tr(loc, "、", ", "));
                RailTooltipCopy::new(
                    tr(loc, "蓝牙已连接", "Bluetooth Connected"),
                    None,
                    Some(joined),
                )
            })
        }
        "batt" => {
            if let Some(summary) =
                summarize_rail_wireless_battery(&model.wireless_batteries.devices, loc)
            {
                let mut parts = summary.tooltip.splitn(2, " · ");
                let first = parts.next().unwrap_or(&summary.tooltip).to_string();
                let rest = parts.next().map(ToOwned::to_owned);
                Some(RailTooltipCopy::new(first, None, rest))
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "无线外设电量", "Wireless Battery"),
                    None,
                    Some(
                        tr(
                            loc,
                            "左键控制舱 · 右键外设管理",
                            "Click Deck · Right-click Studio",
                        )
                        .to_string(),
                    ),
                ))
            }
        }
        "perf" => {
            let mode_lbl = model.snapshot.perf_mode.label(loc);
            Some(match loc {
                UiLocale::ZhCn => RailTooltipCopy::new(
                    format!("性能档位 · {mode_lbl}"),
                    None,
                    Some("点击循环切换".to_string()),
                ),
                UiLocale::EnUs => RailTooltipCopy::new(
                    format!("Performance · {mode_lbl}"),
                    None,
                    Some("Click to cycle".to_string()),
                ),
            })
        }
        "notif" => {
            let unread = model.snapshot.unread_notifications;
            Some(if model.snapshot.dnd_enabled {
                match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        "通知中心",
                        None,
                        Some(format!("勿扰已开 · {unread} 未读 · 中键关勿扰")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        "Notifications",
                        None,
                        Some(format!("DND On · {unread} Unread · Mid Toggle")),
                    ),
                }
            } else {
                match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        "通知与日历",
                        None,
                        Some(format!("{unread} 未读 · 中键勿扰")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        "Notifications & Calendar",
                        None,
                        Some(format!("{unread} Unread · Mid DND")),
                    ),
                }
            })
        }
        "ai" => Some(RailTooltipCopy::new(
            tr(loc, "AI 智能助手 (Mod+A)", "AI Assistant (Mod+A)"),
            None,
            None,
        )),
        "deck" => Some(RailTooltipCopy::new(
            tr(loc, "快捷控制舱与电源面板", "Quick Control Deck & Power"),
            None,
            Some(
                tr(
                    loc,
                    "Mod+Shift+A · 滚轮调亮度",
                    "Mod+Shift+A · Scroll Brightness",
                )
                .to_string(),
            ),
        )),
        "power" => Some(RailTooltipCopy::new(
            tr(loc, "电源控制面板", "Power Menu"),
            None,
            Some("Mod+Shift+Escape".to_string()),
        )),
        other => {
            if let Some(ws_str) = other.strip_prefix("ws:")
                && let Ok(idx) = ws_str.parse::<u8>()
            {
                let ws_name = model
                    .niri
                    .workspaces
                    .iter()
                    .find(|w| w.idx == idx)
                    .and_then(|w| w.name.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                return Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("工作区 {idx:02}"),
                        None,
                        Some(ws_name.unwrap_or("滚轮切换").to_string()),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("Workspace {idx:02}"),
                        None,
                        Some(ws_name.unwrap_or("Scroll to switch").to_string()),
                    ),
                });
            }
            if let Some(win_str) = other.strip_prefix("app:")
                && let Ok(wid) = win_str.parse::<u64>()
                && let Some(win) = model.niri.windows.get(&wid)
            {
                let app_key = win
                    .app_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let group_count = match app_key {
                    Some(k) => model
                        .niri
                        .windows
                        .values()
                        .filter(|w| {
                            w.app_id
                                .as_deref()
                                .map(str::trim)
                                .is_some_and(|a| a.eq_ignore_ascii_case(k))
                        })
                        .count()
                        .max(1),
                    None => 1,
                };
                let ws_idx = win.workspace_id.and_then(|ws_id| {
                    model
                        .niri
                        .workspaces
                        .iter()
                        .find(|w| w.id == ws_id)
                        .map(|w| w.idx)
                });
                return Some(resolve_running_app_identity(
                    win,
                    group_count,
                    ws_idx,
                    &model.desktop_apps,
                    loc,
                ));
            }
            if let Some(item_id) = other.strip_prefix("tray:")
                && let Some(item) = model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
            {
                return Some(resolve_tray_item_identity(item, &model.desktop_apps, loc));
            }
            if let Some(cap_id) = other.strip_prefix("capsule:")
                && let Some(cap) = model
                    .evaluated_rail_capsules
                    .iter()
                    .find(|c| c.id == cap_id)
            {
                return Some(RailTooltipCopy::new(
                    cap.label.clone(),
                    None,
                    Some(super::super::capsule_tooltip::render(cap, loc)),
                ));
            }
            None
        }
    }
}

/// Resolve human-readable, strictly localized tooltip copy for any Stage rail hit-target key.
#[cfg(test)]
pub(crate) fn resolve_stage_rail_tooltip(model: &ShellModel, target: &str) -> Option<String> {
    resolve_stage_rail_tooltip_rich(model, target).map(|copy| copy.to_single_line())
}
