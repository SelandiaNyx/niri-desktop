//! Localized review and readback messages. A switch controls a unit,
//! never the data a trim discarded or applications the OOM policy killed.
//! Only known actions and bounded failure categories reach the interface.

use super::{Field, Issue, Kind, UiLocale};
use niridesk_design::tr;

pub(super) fn name(kind: Kind, loc: UiLocale) -> &'static str {
    match kind {
        Kind::Memory => tr(loc, "内存压力保护", "Memory pressure protection"),
        Kind::Trim => tr(loc, "定期磁盘整理", "Scheduled disk trim"),
    }
}

pub(super) fn description(kind: Kind, loc: UiLocale) -> &'static str {
    match kind {
        Kind::Memory => tr(
            loc,
            "内存紧张时，系统可能结束应用以释放内存。",
            "The system may close applications when memory is low.",
        ),
        Kind::Trim => tr(
            loc,
            "定期通知支持此功能的磁盘释放闲置空间。",
            "Periodically tell supported drives which blocks are no longer in use.",
        ),
    }
}

pub(super) fn field(field: Field, loc: UiLocale) -> &'static str {
    match field {
        Field::Running => tr(loc, "当前运行", "Running"),
        Field::Startup => tr(loc, "开机启动", "At startup"),
    }
}

pub(super) fn transition(field: Field, value: bool, loc: UiLocale) -> &'static str {
    match (field, value) {
        (Field::Running, true) => tr(loc, "当前运行　停止 → 启动", "Running   Off → On"),
        (Field::Running, false) => tr(loc, "当前运行　启动 → 停止", "Running   On → Off"),
        (Field::Startup, true) => tr(loc, "开机启动　关 → 开", "At startup   Off → On"),
        (Field::Startup, false) => tr(loc, "开机启动　开 → 关", "At startup   On → Off"),
    }
}

pub(super) fn impact(
    kind: Kind,
    field: Field,
    value: bool,
    listener: bool,
    loc: UiLocale,
) -> &'static str {
    match (kind, field, value, listener) {
        (Kind::Memory, Field::Startup, _, _) => issue(Issue::PairedStartup, loc),
        (Kind::Memory, Field::Running, true, false) => tr(
            loc,
            "启动服务也会开启监听。内存紧张时，系统可能结束应用并丢失未保存的工作。停止服务不会关闭监听或恢复已结束的应用。",
            "Starting the service also starts its listener. Low memory can cause applications to close and lose unsaved work. Stopping the service leaves the listener on and cannot restore closed applications.",
        ),
        (Kind::Memory, Field::Running, true, true) => tr(
            loc,
            "内存紧张时，系统可能结束应用并丢失未保存的工作。恢复开关不会恢复已结束的应用。开机设置不变。",
            "Low memory can cause applications to close and lose unsaved work. Restoring the switch cannot restore closed applications. Startup stays unchanged.",
        ),
        (Kind::Memory, Field::Running, false, _) => tr(
            loc,
            "停止服务后，系统应对内存紧张的能力可能下降。监听仍可重新启动服务。开机设置不变。",
            "The system may be less responsive under memory pressure. The listener can start the service again. Startup stays unchanged.",
        ),
        (Kind::Trim, Field::Running, true, _) => tr(
            loc,
            "开启计划可能补做错过的整理。恢复开关无法找回已释放的磁盘数据。开机设置不变。",
            "Starting the timer can run a missed trim. Restoring the switch cannot recover discarded data. Startup stays unchanged.",
        ),
        (Kind::Trim, Field::Running, false, _) => tr(
            loc,
            "停止计划不会取消已经开始的整理，也无法找回已释放的磁盘数据。开机设置不变。",
            "Stopping the timer cannot cancel a trim already in progress or recover discarded data. Startup stays unchanged.",
        ),
        (Kind::Trim, Field::Startup, true, _) => tr(
            loc,
            "下次启动时开启计划，届时可能补做错过的整理。恢复开关无法找回已释放的磁盘数据。当前运行状态不变。",
            "The timer can run a missed trim at the next boot. Restoring the switch cannot recover discarded data. The running state stays unchanged.",
        ),
        (Kind::Trim, Field::Startup, false, _) => tr(
            loc,
            "下次启动时不再自动开启计划。当前运行状态不变。已完成的整理无法撤回。",
            "The timer will no longer start automatically at boot. Its running state stays unchanged. Completed trims cannot be undone.",
        ),
    }
}

pub(super) fn issue(reason: Issue, loc: UiLocale) -> &'static str {
    match reason {
        Issue::Missing => tr(
            loc,
            "系统缺少服务或其关联组件。",
            "The service or its companion is missing.",
        ),
        Issue::Unavailable => tr(
            loc,
            "无法读取服务或使用授权助手，请刷新后重试。",
            "Service information or the authorization helper is unavailable. Refresh and try again.",
        ),
        Issue::PairedStartup => tr(
            loc,
            "开机设置还会影响监听，暂时只显示状态。",
            "Startup also controls a listener, so this setting is read-only.",
        ),
        Issue::Linked => tr(
            loc,
            "其他启动链接也会改变，已保留原设置。",
            "Other startup links would change. Existing settings were kept.",
        ),
        Issue::Custom => tr(
            loc,
            "服务已被屏蔽、自定义或来源不明，无法安全更改。",
            "This service is masked, customized or from an unverified source. Changes are unavailable.",
        ),
        Issue::Competing => tr(
            loc,
            "另一项内存保护已启用，无法同时开启。",
            "Another memory protection service is enabled or running.",
        ),
        Issue::Busy => tr(
            loc,
            "系统正在处理相关任务，请稍后刷新。",
            "A related job is in progress. Refresh shortly.",
        ),
        Issue::Failed => tr(
            loc,
            "服务或关联任务运行失败，请在系统服务中查看日志。",
            "A related service failed. Review its logs in System Services.",
        ),
        Issue::Changed => tr(
            loc,
            "服务或关联项已经变化，请刷新后重新确认。",
            "The service or its companion changed. Refresh and review again.",
        ),
        Issue::Cancelled => tr(loc, "已取消管理员授权。", "Authorization was cancelled."),
        Issue::Denied => tr(
            loc,
            "授权未通过，或管理员助手无法启动。",
            "Authorization was denied or the administrator helper could not start.",
        ),
        Issue::Unconfirmed => tr(
            loc,
            "无法确认结果。请先刷新并核对当前状态，避免重复执行。",
            "The result could not be confirmed. Refresh and check the current state before trying again.",
        ),
        Issue::Snapshot => tr(
            loc,
            "无法核实恢复记录，请刷新并检查实际状态。",
            "The restore record could not be verified. Refresh and check the current state.",
        ),
    }
}
