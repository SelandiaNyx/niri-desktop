//! Pure Wave 1–2 cockpit signal classifiers mapping `niridesk-sys` probe snapshots into
//! single-language [`CockpitSignalView`] descriptors (zero GTK dependency).
//!
//! - **Owns**: `classify_vpn_signal`, `classify_proxy_signal`, `classify_echo_cancel_signal`, and
//!   `classify_timers_signal`.
//! - **Does NOT own**: Signal enum/view definitions (`cockpit_types.rs`), async probe scheduling
//!   (`cockpit_strip.rs`), or GTK label rendering (`tile_widgets.rs`).
//! - **Fault-isolation & safety boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking
//!   paths; never surfaces proxy URLs/credentials in output text; raw WireGuard interface or NM
//!   connection names are flagged `detail_is_raw: true` for `.nd-user-content` audit hygiene.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    EchoCancelStatus, NmSavedConnection, SystemProxyConfig, SystemdTimerInfo,
    WireGuardInterfaceInfo,
};

use super::cockpit_types::CockpitSignalView;
use crate::domains::BadgeKind;

/// Classify live WireGuard + NetworkManager VPN state into a crisp cockpit indicator.
pub fn classify_vpn_signal(
    wg_ifaces: &[WireGuardInterfaceInfo],
    nm_conns: &[NmSavedConnection],
    loc: UiLocale,
) -> CockpitSignalView {
    let wg_active: Vec<&WireGuardInterfaceInfo> = wg_ifaces
        .iter()
        .filter(|w| w.operstate.eq_ignore_ascii_case("up"))
        .collect();
    let nm_vpn_saved: Vec<&NmSavedConnection> = nm_conns
        .iter()
        .filter(|c| c.is_vpn_or_tunnel)
        .collect();
    let nm_vpn_active: Vec<&&NmSavedConnection> =
        nm_vpn_saved.iter().filter(|c| c.is_active).collect();

    let active_count = wg_active.len().max(nm_vpn_active.len());
    let saved_count = nm_vpn_saved.len().max(wg_ifaces.len());

    if active_count > 0 {
        let badge_text = match loc {
            UiLocale::ZhCn => format!("{active_count} 在线"),
            UiLocale::EnUs => format!("{active_count} Active"),
        };
        if active_count == 1 {
            if let Some(wg) = wg_active.first()
                && !wg.interface.trim().is_empty()
            {
                return CockpitSignalView {
                    badge_kind: BadgeKind::Ok,
                    badge_text,
                    detail_text: wg.interface.trim().to_string(),
                    detail_is_raw: true,
                };
            }
            if let Some(nm) = nm_vpn_active.first()
                && !nm.name.trim().is_empty()
            {
                return CockpitSignalView {
                    badge_kind: BadgeKind::Ok,
                    badge_text,
                    detail_text: nm.name.trim().to_string(),
                    detail_is_raw: true,
                };
            }
        }
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text,
            detail_text: tr(loc, "加密隧道运行中", "Encrypted tunnel up").to_string(),
            detail_is_raw: false,
        }
    } else if saved_count > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: match loc {
                UiLocale::ZhCn => format!("{saved_count} 已保存"),
                UiLocale::EnUs => format!("{saved_count} Saved"),
            },
            detail_text: tr(loc, "未连接 · 点击启用", "Disconnected · Open").to_string(),
            detail_is_raw: false,
        }
    } else {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "未启用", "Inactive").to_string(),
            detail_text: tr(loc, "暂无隧道配置", "No tunnels saved").to_string(),
            detail_is_raw: false,
        }
    }
}

/// Classify isolated session proxy state (`60-niridesk-proxy.conf`) without leaking secrets.
pub fn classify_proxy_signal(cfg: &SystemProxyConfig, loc: UiLocale) -> CockpitSignalView {
    if !cfg.enabled {
        return CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "直连", "Direct").to_string(),
            detail_text: tr(loc, "未启用会话代理", "No session proxy").to_string(),
            detail_is_raw: false,
        };
    }

    let has_http = !cfg.http_proxy.trim().is_empty() || !cfg.https_proxy.trim().is_empty();
    let has_all = !cfg.all_proxy.trim().is_empty();
    let all_is_socks = cfg
        .all_proxy
        .trim()
        .to_ascii_lowercase()
        .starts_with("socks");

    let detail_text = match (loc, has_http, has_all, all_is_socks) {
        (UiLocale::ZhCn, true, true, true) => "HTTP/HTTPS/SOCKS5",
        (UiLocale::ZhCn, true, true, false) => "HTTP/HTTPS 与全局",
        (UiLocale::ZhCn, true, false, _) => "HTTP/HTTPS",
        (UiLocale::ZhCn, false, true, true) => "SOCKS5 代理",
        (UiLocale::ZhCn, false, true, false) => "全局代理",
        (UiLocale::ZhCn, false, false, _) => "会话代理已启用",
        (UiLocale::EnUs, true, true, true) => "HTTP & SOCKS5",
        (UiLocale::EnUs, true, true, false) => "HTTP/HTTPS & All",
        (UiLocale::EnUs, true, false, _) => "HTTP / HTTPS",
        (UiLocale::EnUs, false, true, true) => "SOCKS5 Proxy",
        (UiLocale::EnUs, false, true, false) => "All Traffic",
        (UiLocale::EnUs, false, false, _) => "Enabled",
    };

    CockpitSignalView {
        badge_kind: BadgeKind::Ok,
        badge_text: tr(loc, "已启用", "Active").to_string(),
        detail_text: detail_text.to_string(),
        detail_is_raw: false,
    }
}

/// Classify PipeWire built-in WebRTC echo-cancel & noise suppression state.
pub fn classify_echo_cancel_signal(st: &EchoCancelStatus, loc: UiLocale) -> CockpitSignalView {
    if !st.is_supported() {
        CockpitSignalView {
            badge_kind: BadgeKind::Warn,
            badge_text: tr(loc, "模块缺失", "Unavailable").to_string(),
            detail_text: tr(loc, "缺少 PipeWire AEC 模块", "PipeWire AEC missing").to_string(),
            detail_is_raw: false,
        }
    } else if st.conf_installed && st.runtime_node_active {
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text: tr(loc, "运行中", "Active").to_string(),
            detail_text: tr(loc, "WebRTC 降噪已开启", "WebRTC AEC active").to_string(),
            detail_is_raw: false,
        }
    } else if st.conf_installed {
        CockpitSignalView {
            badge_kind: BadgeKind::Accent,
            badge_text: tr(loc, "待重载", "Pending").to_string(),
            detail_text: tr(loc, "配置已写入", "Configured").to_string(),
            detail_is_raw: false,
        }
    } else if st.easyeffects.running {
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text: tr(loc, "第三方接管", "EasyEffects").to_string(),
            detail_text: tr(loc, "EasyEffects 正在运行", "EasyEffects running").to_string(),
            detail_is_raw: false,
        }
    } else {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "未启用", "Off").to_string(),
            detail_text: tr(loc, "点击开启麦克风降噪", "Click to enable noise guard").to_string(),
            detail_is_raw: false,
        }
    }
}

/// Classify active/failed system + user systemd `.timer` scheduled tasks.
pub fn classify_timers_signal(
    sys_timers: &[SystemdTimerInfo],
    user_timers: &[SystemdTimerInfo],
    loc: UiLocale,
) -> CockpitSignalView {
    let sys_active = sys_timers
        .iter()
        .filter(|t| t.active_state == "active")
        .count();
    let user_active = user_timers
        .iter()
        .filter(|t| t.active_state == "active")
        .count();
    let total_active = sys_active + user_active;
    let total_all = sys_timers.len() + user_timers.len();
    let failed = sys_timers
        .iter()
        .chain(user_timers.iter())
        .filter(|t| t.active_state == "failed")
        .count();

    if failed > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Err,
            badge_text: match loc {
                UiLocale::ZhCn => format!("{failed} 异常"),
                UiLocale::EnUs => format!("{failed} Failed"),
            },
            detail_text: match loc {
                UiLocale::ZhCn => format!("{total_active} 个定时器运行中"),
                UiLocale::EnUs => format!("{total_active} active timers"),
            },
            detail_is_raw: false,
        }
    } else if total_active > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text: match loc {
                UiLocale::ZhCn => format!("{total_active} 运行中"),
                UiLocale::EnUs => format!("{total_active} Active"),
            },
            detail_text: match loc {
                UiLocale::ZhCn => format!("{sys_active} 系统 · {user_active} 用户"),
                UiLocale::EnUs => format!("{sys_active} sys · {user_active} user"),
            },
            detail_is_raw: false,
        }
    } else if total_all > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "均未激活", "Idle").to_string(),
            detail_text: match loc {
                UiLocale::ZhCn => format!("已配置 {total_all} 个任务"),
                UiLocale::EnUs => format!("{total_all} timers configured"),
            },
            detail_is_raw: false,
        }
    } else {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "无活跃", "0 Active").to_string(),
            detail_text: tr(loc, "暂无定时任务数据", "No systemd timers").to_string(),
            detail_is_raw: false,
        }
    }
}
