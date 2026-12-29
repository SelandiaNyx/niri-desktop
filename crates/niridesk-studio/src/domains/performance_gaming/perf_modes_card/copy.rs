//! Distinguish saved desktop policy, observed hardware profile and a
//! temporary hold. Never advertise scheduler, VRR or audio changes.

use niridesk_design::tr;
use niridesk_ipc::{PerformanceReview, PerformanceUndo, PowerProfile, UiLocale};

pub(super) fn details(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "游戏模式申请性能档，按偏好开启勿扰、暂停或静音壁纸。自动识别仅匹配聚焦窗口的应用标识。电源档与保存的偏好一致时临时申请性能档，失焦时释放。手动选择或其他应用的请求优先。不会调整内核调度、屏幕刷新策略和音频缓冲。",
        "Gaming requests Performance and may enable Do Not Disturb, pause wallpaper or mute it. Automatic detection uses focused application IDs. It requests a temporary hold only when the current profile matches your saved preference, then releases it on focus loss. Manual changes and other apps take priority. Kernel scheduling, refresh policy and audio buffers stay unchanged.",
    )
}

fn profile(loc: UiLocale, power: PowerProfile) -> &'static str {
    match power {
        PowerProfile::Saver => tr(loc, "节能", "Power saver"),
        PowerProfile::Balanced => tr(loc, "均衡", "Balanced"),
        PowerProfile::Performance => tr(loc, "性能", "Performance"),
    }
}

pub(super) fn status(loc: UiLocale, view: PerformanceReview) -> String {
    let saved = view.saved.mode.label(loc);
    let active = view.power.map_or(tr(loc, "未核实", "unverified"), |p| {
        profile(loc, p.active)
    });
    let mut parts = vec![match loc {
        UiLocale::ZhCn => format!("已保存{saved}偏好，系统电源档位为{active}"),
        UiLocale::EnUs => format!("Saved preference {saved} · System power profile {active}"),
    }];
    if let Some(power) = view.power {
        if view.temporary_game {
            parts.push(tr(loc, "游戏临时申请中", "Temporary game hold").into());
        } else if power.held_elsewhere {
            parts.push(
                tr(
                    loc,
                    "其他应用正在使用，暂不切换",
                    "Another application has a hold. Switching is paused.",
                )
                .into(),
            );
        } else if !power.performance {
            parts.push(tr(loc, "此服务未提供性能档", "Performance is unavailable").into());
        } else if view.saved.auto_enabled && PowerProfile::for_mode(view.saved.mode) != power.active
        {
            parts.push(tr(loc,"电源档与保存的偏好不同，自动申请已暂停","The power profile differs from the saved preference. Automatic requests are paused.").into());
        }
        if power.degraded == Some(true) {
            parts.push(
                tr(
                    loc,
                    "系统限制了性能",
                    "Performance is limited by the system",
                )
                .into(),
            );
        }
    } else {
        parts.push(tr(loc,"无法核实正在运行的电源服务，可关闭自动模式或撤销偏好","No running power service could be verified. You can still turn off automatic mode or undo preferences.").into());
    }
    parts.join(" · ")
}

pub(super) fn undo(loc: UiLocale, undo: PerformanceUndo) -> String {
    let mode = undo.saved.mode.label(loc);
    let auto = if undo.saved.auto_enabled {
        tr(loc, "开启", "on")
    } else {
        tr(loc, "关闭", "off")
    };
    let effect = match undo.restore_power {
        None => tr(
            loc,
            "仅恢复保存的偏好，不写入系统电源档位。",
            "Only saved preferences will be restored. The system power profile will not be set.",
        )
        .into(),
        Some(power) => {
            let target = profile(loc, power);
            match loc {
                UiLocale::ZhCn => format!("重新核实后将系统电源档位恢复为{target}。"),
                UiLocale::EnUs => {
                    format!("The system power profile will return to {target} after verification.")
                }
            }
        }
    };
    match loc {
        UiLocale::ZhCn => format!(
            "将恢复{mode}偏好，自动识别为{auto}。{effect}如有本次游戏临时申请，将一并释放。"
        ),
        UiLocale::EnUs => format!(
            "Restore the {mode} preference with automatic detection {auto}. {effect} Any temporary game request from this session will be released."
        ),
    }
}
