//! Shared text for GTK fallback and Stage hover. Use structured readings so
//! language changes never restart probes, expose file paths or display raw
//! systemctl output. The host label is already marked as user content.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{EvaluatedRailCapsule, RailProbeDetail, RailUnitState};

fn unit_status(loc: UiLocale, state: RailUnitState) -> &'static str {
    match state {
        RailUnitState::Active => tr(loc, "正在运行", "Running"),
        RailUnitState::Inactive => tr(loc, "已停止", "Stopped"),
        RailUnitState::Failed => tr(loc, "运行失败", "Failed"),
        RailUnitState::Starting => tr(loc, "正在启动", "Starting"),
        RailUnitState::Stopping => tr(loc, "正在停止", "Stopping"),
        RailUnitState::Reloading => tr(loc, "正在重新载入", "Reloading"),
        RailUnitState::Unknown => tr(loc, "状态未知", "Unknown"),
        RailUnitState::Skipped => tr(loc, "未检查", "Not checked"),
        RailUnitState::Invalid => tr(loc, "服务名无效", "Invalid service name"),
        RailUnitState::Timeout => tr(loc, "检查超时", "Check timed out"),
        RailUnitState::Unavailable => tr(loc, "无法读取服务状态", "Service status unavailable"),
    }
}

pub(super) fn render(cap: &EvaluatedRailCapsule, loc: UiLocale) -> String {
    match &cap.detail {
        RailProbeDetail::Port(port) => {
            let name = tr(loc, "本机端口", "Local port");
            let status = if cap.active {
                tr(loc, "可以连接", "Reachable")
            } else {
                tr(loc, "无法连接", "Unreachable")
            };
            format!("{name} {port} · {status}")
        }
        RailProbeDetail::Service { unit, user, state } => {
            let scope = if *user {
                tr(loc, "用户服务", "User service")
            } else {
                tr(loc, "系统服务", "System service")
            };
            let status = unit_status(loc, *state);
            format!("{scope} {unit} · {status}")
        }
        RailProbeDetail::Temperature {
            source,
            degrees,
            threshold,
        } => {
            let limit = tr(loc, "提醒温度", "Alert threshold");
            format!("{source} · {degrees} °C · {limit} {threshold} °C")
        }
        RailProbeDetail::MissingSensor(name) => {
            let status = tr(loc, "温度传感器不可用", "Temperature sensor unavailable");
            if name.is_empty() {
                status.to_owned()
            } else {
                format!("{name} · {status}")
            }
        }
        RailProbeDetail::File(Some(text)) => text.clone(),
        RailProbeDetail::File(None) => {
            tr(loc, "无法读取状态内容", "Status text unavailable").to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_tooltips_follow_the_language_without_repolling() {
        for detail in [
            RailProbeDetail::Port(83),
            RailProbeDetail::Service {
                unit: "42".into(),
                user: true,
                state: RailUnitState::Timeout,
            },
            RailProbeDetail::MissingSensor(String::new()),
            RailProbeDetail::File(None),
        ] {
            let cap = EvaluatedRailCapsule {
                id: "item".into(),
                label: "label".into(),
                text: "-".into(),
                warn: false,
                active: false,
                detail,
            };
            let zh = render(&cap, UiLocale::ZhCn);
            let en = render(&cap, UiLocale::EnUs);
            assert!(!zh.chars().any(|c| c.is_ascii_alphabetic()));
            assert!(!en.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)));
            assert_ne!(zh, en);
        }
    }
}
