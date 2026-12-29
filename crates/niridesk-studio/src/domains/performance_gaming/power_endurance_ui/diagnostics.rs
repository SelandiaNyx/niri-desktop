//! Localized battery summaries and collapsed sensor details. Preserve
//! real zero readings, keep estimates per battery, and label mixed or
//! incomplete policies explicitly. Sensor rails can overlap.

use super::{Rule, UiLocale, build_list, tr};
use crate::domains::{build_disclosure, build_list_row};
use gtk4::prelude::*;
use niridesk_sys::{
    hardware_control::supply::ChargeState,
    os_convergence::power_endurance::{Battery, Diagnostics, Policies},
};

fn unknown(loc: UiLocale) -> &'static str {
    tr(loc, "未知", "Unknown")
}
fn state(loc: UiLocale, state: ChargeState) -> &'static str {
    match state {
        ChargeState::Charging => tr(loc, "充电中", "Charging"),
        ChargeState::Discharging => tr(loc, "放电中", "Discharging"),
        ChargeState::Full => tr(loc, "已充满", "Full"),
        ChargeState::NotCharging => tr(loc, "未充电", "Not charging"),
        ChargeState::Unknown => tr(loc, "充放电状态未知", "Charge state unknown"),
    }
}

fn watts(loc: UiLocale, w: f64) -> String {
    format!("{w:.2} {}", tr(loc, "瓦", "W"))
}

pub(super) fn report(loc: UiLocale, battery: &Battery) -> String {
    let mut parts = vec![state(loc, battery.state).to_owned()];
    if let Some(w) = battery.watts {
        parts.push(watts(loc, w));
    }
    if let Some(minutes) = battery.minutes {
        let time = match loc {
            UiLocale::ZhCn if minutes >= 60 => {
                format!("{} 小时 {} 分钟", minutes / 60, minutes % 60)
            }
            UiLocale::ZhCn => format!("{minutes} 分钟"),
            UiLocale::EnUs if minutes >= 60 => format!("{} h {} min", minutes / 60, minutes % 60),
            UiLocale::EnUs => format!("{minutes} min"),
        };
        let mode = if battery.state == ChargeState::Charging {
            tr(loc, "预计充满还需", "Estimated time to full")
        } else {
            tr(loc, "预计剩余", "Estimated time left")
        };
        parts.push(format!("{mode} {time}"));
    }
    parts.join(" · ")
}

fn line(rows: &gtk4::Box, title: &str, detail: &str, dynamic: bool) {
    let row = build_list_row(None, title, Some(detail), false);
    if dynamic {
        row.title.add_css_class("nd-user-content");
        if let Some(label) = row.subtitle {
            label.add_css_class("nd-user-content");
        }
    }
    rows.append(&row.root);
}

pub(super) fn summary(loc: UiLocale, data: &Diagnostics) -> gtk4::Box {
    let rows = build_list();
    let external = match data.online {
        Some(true) => tr(loc, "已连接", "Connected"),
        Some(false) => tr(loc, "未连接", "Disconnected"),
        None => unknown(loc),
    };
    let source = if data.batteries.is_empty() {
        tr(loc, "未识别到系统电池", "No verified system battery")
    } else {
        tr(
            loc,
            "按当前读数估算，负载变化会影响续航",
            "Estimates vary with the current load",
        )
    };
    line(
        &rows,
        &format!("{} · {external}", tr(loc, "外接电源", "External power")),
        source,
        false,
    );
    for battery in &data.batteries {
        let percent = battery
            .percent
            .map(|n| format!("{n}%"))
            .unwrap_or_else(|| tr(loc, "电量未知", "Charge unknown").into());
        line(
            &rows,
            &format!("{} · {percent}", battery.name),
            &report(loc, battery),
            true,
        );
    }
    if data.batteries_partial {
        line(
            &rows,
            tr(loc, "电池列表不完整", "Battery list incomplete"),
            tr(
                loc,
                "仅显示可核实的电池。",
                "Showing verified batteries only.",
            ),
            false,
        );
    }
    rows
}

pub(super) fn health(loc: UiLocale, b: &Battery) -> String {
    let mut lines = Vec::new();
    if let Some(value) = b.health_percent {
        lines.push(format!("{} {value:.1}%", tr(loc, "健康度", "Health")));
    }
    if let Some(cycles) = b.cycles {
        lines.push(format!("{} {cycles}", tr(loc, "充电循环", "Cycles")));
    }
    for (zh, en, n) in [
        ("剩余", "Remaining", b.energy_wh),
        ("满充", "Full", b.full_wh),
        ("设计容量", "Design", b.design_wh),
    ] {
        if let Some(n) = n {
            lines.push(format!(
                "{} {n:.1} {}",
                tr(loc, zh, en),
                tr(loc, "瓦时", "Wh")
            ));
        }
    }
    if lines.is_empty() {
        return unknown(loc).into();
    }
    lines.join(" · ")
}

pub(super) fn policies(loc: UiLocale, group: &Policies) -> String {
    let mut values = Vec::new();
    if group.counts.len() > 1 {
        values.push(tr(loc, "混合策略", "Mixed policies").to_owned());
    }
    for (name, count) in &group.counts {
        values.push(format!("{name} × {count}"));
    }
    if group.partial {
        values.push(tr(loc, "读数不完整", "Partial readings").to_owned());
    }
    if values.is_empty() {
        return tr(loc, "未报告", "Not reported").into();
    }
    values.join(" · ")
}

pub(super) fn details(loc: UiLocale, data: &Diagnostics) -> gtk4::Box {
    let rows = build_list();
    for battery in &data.batteries {
        line(&rows, &battery.name, &health(loc, battery), true);
    }
    line(
        &rows,
        tr(loc, "串行存储链路节能策略", "SATA link power by host"),
        &policies(loc, &data.sata),
        true,
    );
    line(
        &rows,
        tr(loc, "处理器能耗偏好", "CPU energy preference by policy"),
        &policies(loc, &data.epp),
        true,
    );
    line(
        &rows,
        tr(loc, "高速总线链路节能策略", "PCIe link power management"),
        data.aspm.as_deref().unwrap_or_else(|| unknown(loc)),
        true,
    );
    let watchdog = match data.watchdog {
        Some(true) => tr(loc, "开启", "On"),
        Some(false) => tr(loc, "关闭", "Off"),
        None => unknown(loc),
    };
    line(
        &rows,
        tr(loc, "不可屏蔽中断看门狗", "NMI watchdog"),
        watchdog,
        false,
    );
    if data.legacy == Rule::Present {
        line(
            &rows,
            tr(loc, "之前的开机调优文件", "Previous boot tuning file"),
            "98-niridesk-power-tune.conf",
            true,
        );
    }
    if !data.rails.is_empty() {
        line(
            &rows,
            tr(loc, "功耗传感器", "Power sensors"),
            tr(
                loc,
                "测量范围可能重叠，无法相加得到整机功耗。",
                "Channels may overlap. Their sum cannot represent total system power.",
            ),
            false,
        );
        for rail in &data.rails {
            line(&rows, &rail.label, &watts(loc, rail.watts), true);
        }
    }
    build_disclosure(
        tr(
            loc,
            "电池健康、链路策略与功耗传感器",
            "Battery health, link policies and power sensors",
        ),
        None,
        false,
        &rows,
    )
}
