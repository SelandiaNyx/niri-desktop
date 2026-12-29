//! Bilingual names for kernel fields, supported values and verified
//! outcomes. Unknown strings never reach visible or accessible labels.

use super::{Field, Group, Issue, Review, Scope, UiLocale};
use niridesk_design::tr;

pub(super) fn name(group: Group, loc: UiLocale) -> &'static str {
    match group {
        Group::HugePages => tr(loc, "透明大页", "Transparent huge pages"),
        Group::VirtualMemory => tr(loc, "虚拟内存", "Virtual memory"),
    }
}

pub(super) fn field(key: Field, loc: UiLocale) -> &'static str {
    match key {
        Field::Swappiness => tr(loc, "交换倾向", "Swappiness"),
        Field::MapCount => tr(loc, "每个进程的映射数上限", "Memory maps per process"),
        Field::CachePressure => tr(loc, "目录缓存回收力度", "Cache pressure"),
        Field::Enabled => tr(loc, "大页分配", "Page allocation"),
        Field::Defrag => tr(loc, "内存整理", "Defragmentation"),
    }
}

pub(super) fn hint(key: Field, loc: UiLocale) -> &'static str {
    match key {
        Field::Swappiness => tr(
            loc,
            "0 到 200。数值越高，越倾向于把匿名内存换出。",
            "0 to 200. Higher values favor swapping out anonymous memory.",
        ),
        Field::MapCount => tr(
            loc,
            "65530 到 2147483642。降低上限可能导致应用分配失败。",
            "65530 to 2147483642. Lower limits may cause allocation failures.",
        ),
        Field::CachePressure => tr(
            loc,
            "10 到 200。数值越高，越倾向于释放目录和文件元数据缓存。",
            "10 to 200. Higher values reclaim directory and inode caches more aggressively.",
        ),
        Field::Enabled => tr(
            loc,
            "控制全局分配策略。单独设置的大页尺寸仍可有自己的规则。",
            "Global allocation policy. Individual page sizes may have their own settings.",
        ),
        Field::Defrag => tr(
            loc,
            "整理内存有助于分配大页，也可能让应用暂时等待。",
            "Compaction can help allocate large pages but may stall applications.",
        ),
    }
}

pub(super) fn value(key: Field, raw: &str, loc: UiLocale) -> String {
    if key.bounds().is_some() && raw.parse::<u32>().is_ok_and(|n| n.to_string() == raw) {
        return raw.to_owned();
    }
    match (key, raw) {
        (Field::Enabled | Field::Defrag, "madvise") => tr(loc, "应用请求时", "On request"),
        (Field::Enabled | Field::Defrag, "always") => tr(loc, "始终", "Always"),
        (Field::Enabled | Field::Defrag, "never") => tr(loc, "不自动启用", "Never automatically"),
        (Field::Defrag, "defer") => tr(loc, "后台整理", "Background"),
        (Field::Defrag, "defer+madvise") => tr(loc, "后台或按需", "Background or on request"),
        _ => tr(loc, "未知", "Unknown"),
    }
    .to_owned()
}

pub(super) fn unavailable(loc: UiLocale) -> &'static str {
    tr(loc, "不可用", "Unavailable")
}

pub(super) fn missing(loc: UiLocale) -> &'static str {
    tr(loc, "未指定", "Not set")
}

pub(super) fn problem(error: Issue, loc: UiLocale) -> &'static str {
    match error {
        Issue::Unavailable => tr(loc, "无法读取当前设置。", "Settings are unavailable."),
        Issue::Unsupported => tr(
            loc,
            "无法核实规则或内核支持的选项，已停止操作。",
            "The rules or kernel options could not be verified. The operation was stopped.",
        ),
        Issue::ReadOnly => tr(
            loc,
            "当前仅供查看，无法确保安全写入和撤销。",
            "View only. A safe change and undo cannot be guaranteed.",
        ),
        Issue::Invalid => tr(
            loc,
            "请核对所选的数值与范围。",
            "Check the selected values and ranges.",
        ),
        Issue::NoChange => tr(
            loc,
            "所选项目与目标值一致。",
            "The selected settings already match.",
        ),
        Issue::NoUndo => tr(
            loc,
            "没有可核实的撤销记录。",
            "There is no verified change to undo.",
        ),
        Issue::Changed => tr(
            loc,
            "设置已变化。请重新读取并核对。",
            "Settings changed. Reload and review them again.",
        ),
        Issue::NoHelper => tr(
            loc,
            "未找到可信的管理组件。请核对安装状态。",
            "A trusted administrator helper is unavailable. Check the installation.",
        ),
        Issue::Cancelled => tr(
            loc,
            "已取消授权，草稿仍保留。",
            "Authorization cancelled. Your draft is intact.",
        ),
        Issue::Denied => tr(loc, "未获得所需权限。", "Permission was not granted."),
        Issue::Unverified => tr(
            loc,
            "无法确认最终状态，部分设置可能已生效。请重新读取并逐项核对。",
            "The result is uncertain. Some settings may have changed. Reload and check each value.",
        ),
    }
}

pub(super) fn action(scope: Scope, undo: bool, loc: UiLocale) -> &'static str {
    match (scope, undo) {
        (Scope::Live, false) => tr(loc, "授权并立即应用", "Authorize and apply now"),
        (Scope::Startup, false) => tr(loc, "授权并保存开机设置", "Authorize and save for startup"),
        (Scope::Live, true) => tr(loc, "授权并撤销即时调整", "Authorize and undo live changes"),
        (Scope::Startup, true) => tr(
            loc,
            "授权并撤销开机设置",
            "Authorize and undo startup changes",
        ),
    }
}

pub(super) fn done(scope: Scope, undo: bool, loc: UiLocale) -> &'static str {
    match (scope, undo) {
        (Scope::Live, false) => tr(
            loc,
            "已应用并核对当前值，开机设置保持原样。",
            "Live settings verified. Startup settings are unchanged.",
        ),
        (Scope::Startup, false) => tr(
            loc,
            "已保存并核对开机设置。当前值保持原样。",
            "Startup settings saved and verified. Live values are unchanged.",
        ),
        (Scope::Live, true) => tr(
            loc,
            "已恢复并核对原来的即时设置。",
            "Previous live values restored and verified.",
        ),
        (Scope::Startup, true) => tr(
            loc,
            "已恢复并核对原来的开机设置。",
            "Previous startup settings restored and verified.",
        ),
    }
}

pub(super) fn summary(review: &Review, loc: UiLocale) -> String {
    let mut result=match review.scope(){
        Scope::Live=>tr(loc,"本次开机内立即调整，影响所有用户。若某项失败，将尝试恢复已改的项目。","Apply now for all users until reboot. If a write fails, Studio will try to restore earlier values."),
        Scope::Startup if review.removes_file()=>tr(loc,"撤销首次保存，移除本应用创建的开机设置文件。当前值保持原样。","Undo the first save by removing the startup file created by Studio. Live values are unchanged."),
        Scope::Startup=>tr(loc,"修改本应用的开机设置，保留当前值。其他系统规则也可能影响下次开机的实际值。","Change Studio’s startup settings and leave live values in place. Other system rules may also affect the next boot."),
    }.to_owned();
    for change in review.changes() {
        let label = field(change.field, loc);
        let display = |v: Option<&str>| {
            v.map(|v| value(change.field, v, loc))
                .unwrap_or_else(|| missing(loc).to_owned())
        };
        let old = display(change.before.as_deref());
        let new = display(change.after.as_deref());
        result.push_str(&format!("\n{label}    {old}  →  {new}"));
    }
    result
}
