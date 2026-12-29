//! Plain scene copy. No untranslated machine slugs or raw peer errors.
//! A saved receipt is never labelled as a live profile. Display unknown,
//! skipped, and unconfirmed operations separately from successful changes.

use super::client::Issue;
use crate::i18n_helpers::perf_mode_copy;
use niridesk_design::tr;
use niridesk_ipc::{
    PowerProfile, SceneAwake, SceneGoal, ScenePart, SceneProfile, SceneReview, SceneSettings,
    SceneStage, UiLocale,
};

pub(super) fn title(p: SceneProfile, l: UiLocale) -> &'static str {
    match p {
        SceneProfile::Focus => tr(l, "专注模式", "Focus"),
        SceneProfile::Gaming => tr(l, "游戏模式", "Gaming"),
        SceneProfile::Presentation => tr(l, "演示模式", "Presentation"),
        SceneProfile::Eco => tr(l, "省电模式", "Eco"),
    }
}
pub(super) fn icons(p: SceneProfile) -> (&'static str, &'static str) {
    match p {
        SceneProfile::Focus => (
            "weather-clear-night-symbolic",
            "notifications-disabled-symbolic",
        ),
        SceneProfile::Gaming => ("input-gaming-symbolic", "applications-games-symbolic"),
        SceneProfile::Presentation => (
            "video-display-symbolic",
            "preferences-desktop-display-symbolic",
        ),
        SceneProfile::Eco => (
            "power-profile-power-saver-symbolic",
            "battery-good-symbolic",
        ),
    }
}

pub(super) fn hint(p: SceneProfile, l: UiLocale) -> &'static str {
    match p {
        SceneProfile::Focus => tr(
            l,
            "打开勿扰和夜灯，收起侧栏数据，使用均衡档。",
            "Silence notifications, enable Night Light, hide rail statistics and use Balanced.",
        ),
        SceneProfile::Gaming => tr(
            l,
            "打开勿扰和保持唤醒，隐藏侧栏，关闭夜灯，申请性能档。",
            "Silence notifications, stay awake, hide the rail, turn off Night Light and request Performance.",
        ),
        SceneProfile::Presentation => tr(
            l,
            "打开勿扰和保持唤醒，收起侧栏数据，关闭夜灯，使用均衡档。",
            "Silence notifications, stay awake, hide rail statistics, turn off Night Light and use Balanced.",
        ),
        SceneProfile::Eco => tr(
            l,
            "打开夜灯并使用节能档，保留手动开启的保持唤醒。",
            "Enable Night Light and use Power Saver. Keep manual Stay Awake requests.",
        ),
    }
}

pub(super) fn issue(e: Issue, l: UiLocale) -> &'static str {
    match e {
        Issue::Read => tr(
            l,
            "无法核实场景记录，可能正有其他操作。原文件已保留，请刷新。",
            "Scene history is unavailable or busy. The original is intact. Refresh to read it again.",
        ),
        Issue::Offline => tr(
            l,
            "无法核实桌面连接。本次没有离线写入，请检查连接后刷新。",
            "The desktop connection could not be verified. Nothing was saved offline. Check the connection and refresh.",
        ),
        Issue::Peer => tr(
            l,
            "桌面暂不支持场景审阅，请更新或重新连接后刷新。",
            "The desktop did not provide a scene review. Update or reconnect and refresh.",
        ),
        Issue::Changed => tr(
            l,
            "审阅已过期或设置已改变，请刷新后重新选择。",
            "Settings changed or this review expired. Refresh and select again.",
        ),
        Issue::Unconfirmed => tr(
            l,
            "操作结果未能确认。请刷新并查看恢复记录，系统不会自动重试。",
            "The result is unconfirmed. Refresh and check the recovery record. No automatic retry will run.",
        ),
    }
}

pub(super) fn action(goal: Option<SceneGoal>, l: UiLocale) -> &'static str {
    match goal {
        Some(SceneGoal::Apply(_)) => tr(l, "应用场景", "Apply scene"),
        Some(SceneGoal::Undo) => tr(l, "恢复所列设置", "Restore listed settings"),
        Some(SceneGoal::Keep) => tr(l, "保留并结束", "Keep and finish"),
        None => tr(l, "确认", "Confirm"),
    }
}

pub(super) fn badge(view: SceneReview, l: UiLocale) -> &'static str {
    match view.stage {
        SceneStage::Incomplete => tr(l, "待核实", "Check result"),
        SceneStage::Ready => tr(l, "请确认", "Review"),
        _ if view.active.is_some() => tr(l, "有恢复记录", "Recovery saved"),
        _ if view.offline => tr(l, "离线", "Offline"),
        _ => tr(l, "日常状态", "Default"),
    }
}

fn field(p: ScenePart, l: UiLocale) -> &'static str {
    match p {
        ScenePart::Quiet => tr(l, "勿扰", "Do Not Disturb"),
        ScenePart::Rail => tr(l, "侧栏", "Rail"),
        ScenePart::Telemetry => tr(l, "侧栏数据", "Rail statistics"),
        ScenePart::Night => tr(l, "夜灯", "Night Light"),
        ScenePart::Awake => tr(l, "保持唤醒", "Stay Awake"),
        ScenePart::Performance => tr(l, "性能", "Performance"),
    }
}

fn value(s: SceneSettings, p: ScenePart, l: UiLocale) -> String {
    let toggle = |v| {
        if v {
            tr(l, "开", "On")
        } else {
            tr(l, "关", "Off")
        }
    };
    let show = |v| {
        if v {
            tr(l, "显示", "Visible")
        } else {
            tr(l, "隐藏", "Hidden")
        }
    };
    match p {
        ScenePart::Quiet => s.quiet.map(|v| toggle(v).to_owned()),
        ScenePart::Rail => s.rail.map(|v| show(v).to_owned()),
        ScenePart::Telemetry => s.telemetry.map(|v| show(v).to_owned()),
        ScenePart::Night => s.night.map(|v| {
            format!(
                "{} · {} {}",
                toggle(v.enabled),
                v.kelvin,
                tr(l, "开尔文", "K")
            )
        }),
        ScenePart::Awake => s.awake.map(|state| {
            match state {
                SceneAwake::Available => tr(l, "未持有", "Not held"),
                SceneAwake::Manual => tr(l, "手动", "Manual"),
                SceneAwake::Scene => tr(l, "场景", "Scene"),
            }
            .to_owned()
        }),
        ScenePart::Performance => s.power.map(|v| {
            let name = perf_mode_copy(v.saved.mode, l).0;
            let auto = if v.saved.auto_enabled {
                tr(l, "自动切换", "Auto switching")
            } else {
                tr(l, "手动", "Manual")
            };
            let mut output = format!("{name} · {auto}");
            if let Some(profile) = v.profile {
                let hardware = match profile {
                    PowerProfile::Saver => tr(l, "节能", "Power Saver"),
                    PowerProfile::Balanced => tr(l, "均衡", "Balanced"),
                    PowerProfile::Performance => tr(l, "性能", "Performance"),
                };
                output.push_str(&format!(
                    " · {} {hardware}",
                    tr(l, "电源档", "Power profile")
                ));
            }
            output
        }),
    }
    .unwrap_or_else(|| tr(l, "未核实", "Unverified").into())
}

pub(super) fn review(view: SceneReview, l: UiLocale) -> String {
    let mut lines = Vec::new();
    if let Some(p) = view.active {
        lines.push(format!(
            "{} · {}",
            tr(l, "恢复记录", "Recovery record"),
            title(p, l)
        ));
    }
    if view.offline {
        lines.push(tr(l,"桌面已离线。仅保存本地偏好，下次启动生效，不改变当前电源档。","The desktop is offline. Only local preferences are saved for the next start. The current power profile will stay unchanged.").into());
    }
    if view.legacy {
        lines.push(
            tr(
                l,
                "先前记录没有足够的核验信息，已保留原文。",
                "An older record was preserved. Its changes cannot be verified.",
            )
            .into(),
        );
    }
    if let Some(SceneGoal::Apply(p)) = view.goal {
        lines.push(title(p, l).into());
    }
    let summary = match view.stage {
        SceneStage::Ready if view.goal == Some(SceneGoal::Keep) => tr(
            l,
            "保留当前设置并结束场景。之后将无法从这里恢复先前状态。",
            "Keep the current settings and finish the scene. This removes the scene’s restore option.",
        ),
        SceneStage::Ready => tr(
            l,
            "确认后才会更改下列设置。",
            "Only the changes below will be applied after confirmation.",
        ),
        SceneStage::Changed => issue(Issue::Changed, l),
        SceneStage::RestoreFirst => tr(
            l,
            "请先选择恢复设置或保留现状，再切换场景。",
            "Restore the previous settings or keep the current ones before switching scenes.",
        ),
        SceneStage::Incomplete => tr(
            l,
            "有步骤未能确认。请检查恢复记录，已手动修改的设置会保留。",
            "Some steps remain unconfirmed. Check the recovery record. Manual changes are preserved.",
        ),
        SceneStage::Completed if view.goal == Some(SceneGoal::Keep) => tr(
            l,
            "已保留当前设置并结束场景。",
            "Current settings kept. The scene has ended.",
        ),
        SceneStage::Completed if view.offline => {
            tr(l, "已核实本地偏好。", "Local preferences verified.")
        }
        SceneStage::Completed => tr(l, "已核实以下桌面设置。", "Desktop settings verified."),
        SceneStage::NoChange => tr(l, "无需更改。", "No change is needed."),
        SceneStage::Unavailable if view.goal == Some(SceneGoal::Undo) => tr(
            l,
            "没有可安全恢复的项目。请刷新或选择保留现状。",
            "Nothing can be safely restored. Refresh or keep the current settings.",
        ),
        SceneStage::Unavailable => tr(
            l,
            "其余项目已符合或暂时无法核实。",
            "Other settings already match or could not be verified.",
        ),
        _ => "",
    };
    if !summary.is_empty() {
        lines.push(summary.to_owned())
    }
    for p in view.changes.iter() {
        let status = if view.stage == SceneStage::Incomplete {
            if view.confirmed.contains(p) {
                tr(l, "已确认 · ", "Verified · ")
            } else {
                tr(l, "未确认 · ", "Unconfirmed · ")
            }
        } else {
            ""
        };
        lines.push(format!(
            "{status}{}    {}  →  {}",
            field(p, l),
            value(view.before, p, l),
            value(view.target, p, l)
        ));
    }
    if view.changes.contains(ScenePart::Awake) {
        lines.push(tr(l,"保持唤醒只阻止熄屏和休眠，自动锁屏仍按原定时间执行。","Stay Awake blocks display sleep and suspend. Automatic locking stays on its existing schedule.").into());
    }
    if view.changes.contains(ScenePart::Performance) && !view.offline {
        lines.push(tr(l,"电源档影响整台设备。进入或退出游戏模式可能调整壁纸播放和声音。","The power profile affects the whole device. Entering or leaving Gaming may affect wallpaper playback and sound.").into());
    }
    if !view.skipped.is_empty() {
        let fields = view
            .skipped
            .iter()
            .map(|p| format!("{} ({})", field(p, l), value(view.before, p, l)))
            .collect::<Vec<_>>()
            .join(tr(l, "、", ", "));
        lines.push(format!("{} · {fields}", tr(l, "已跳过", "Skipped")));
        lines.push(tr(l,"缺少支持、来源已改变或由其他操作控制的项目会保持原样。","Unsupported settings, external changes and controls held by another operation are left alone.").into());
    }
    lines.join("\n")
}
