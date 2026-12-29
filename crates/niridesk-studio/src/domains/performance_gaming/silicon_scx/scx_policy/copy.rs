//! Bilingual policy warnings and exact file previews. Keep fixed names and
//! paths separate from status. Never render file contents or command errors.

use super::{Prepared, Problem, Review, Scheduler};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn effects(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "只修改所选服务已有的全局预设。服务是否启用、管理器环境覆盖及内核支持都可能影响实际结果。不会启动、停止或重启服务，也不会替换当前调度器。这里的 EEVDF 也是扩展调度器。两项预设互不替代。",
        "Only the selected service’s existing system-wide default changes. Service activation, manager overrides and kernel support determine whether it applies. Services and the current scheduler are left running as they are. scx_eevdf is also an extension. The two defaults are independent.",
    )
}

fn name(loc: UiLocale, choice: Option<Scheduler>) -> String {
    choice.map_or_else(
        || tr(loc, "未指定", "Unset").to_owned(),
        |program| format!("/usr/bin/{}", program.name()),
    )
}

pub(super) fn summary(loc: UiLocale, prepared: &Prepared) -> String {
    let current = name(loc, prepared.review.configured());
    let path = prepared.review.backend().target().path();
    let title = tr(loc, "预设程序", "Default program");
    let mut result = format!("{title} · {current}\n{path}");
    if prepared.choices.is_empty() {
        result.push('\n');
        result.push_str(tr(
            loc,
            "没有其他已核实的调度器或可用撤销。",
            "No other verified scheduler or undo is available.",
        ));
    }
    result
}

pub(super) fn confirm(loc: UiLocale, review: &Review, after: Option<Scheduler>) -> String {
    let before = name(loc, review.configured());
    let after = name(loc, after);
    let backend = review.backend();
    format!(
        "/usr/lib/systemd/system/{}\n{}\n{before} → {after}\n\n{}",
        backend.unit(),
        backend.target().path(),
        effects(loc)
    )
}

pub(super) fn problem(loc: UiLocale, issue: Problem) -> &'static str {
    match issue {
        Problem::Missing => tr(
            loc,
            "未发现本地预设文件。可选调度器软件包为 scx-scheds。",
            "No local default file was found. The optional scheduler package is scx-scheds.",
        ),
        Problem::VendorOnly => tr(
            loc,
            "只发现发行版默认文件。不会直接修改或复制它。",
            "Only a vendor default was found. It will not be edited or copied.",
        ),
        Problem::Unsafe => tr(
            loc,
            "路径、权限或文件归属无法核实，已保护原文件。",
            "The path, permissions or ownership could not be verified. The file is protected.",
        ),
        Problem::Private => tr(
            loc,
            "可能含有私密字段，已隐藏并保护原文件。",
            "Potential private fields detected. The file is hidden and protected.",
        ),
        Problem::Format => tr(
            loc,
            "自定义参数、其他调度器或不兼容的格式受保护。只支持单个已知名称与默认参数。",
            "Custom arguments, other schedulers and unsupported formats are protected. Only a single known name with default arguments is supported.",
        ),
        Problem::MultipleFiles => tr(
            loc,
            "两处本地加载器文件同时存在，已保护两份配置。",
            "Both local Loader files exist. Both are protected.",
        ),
        Problem::Unit => tr(
            loc,
            "服务定义、程序或加载器接口与支持的版本不符，或存在其他覆盖。保留原文件。",
            "The service definition, program or Loader interface could not be verified, or an override exists. The file is preserved.",
        ),
        Problem::Program => tr(
            loc,
            "未找到可核实的调度器，或原预设所指的程序缺失或重名。",
            "No scheduler could be verified, or the configured program is missing or shadowed.",
        ),
        Problem::NoChange => tr(loc, "没有可用的变更。", "No change is available."),
        Problem::Changed => tr(
            loc,
            "预设或安装内容已变化。请核对最新结果。",
            "The policy or installation changed. Review the latest result.",
        ),
        Problem::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Problem::HelperUnavailable => tr(
            loc,
            "找不到可信的配置助手。",
            "The verified configuration helper is unavailable.",
        ),
        Problem::Unconfirmed => tr(
            loc,
            "无法确认写入结果。请先核对当前预设。",
            "The write could not be verified. Check the current default first.",
        ),
        Problem::Failed => tr(
            loc,
            "操作未能核实。请核对当前预设后再试。",
            "The operation could not be verified. Check the current default before retrying.",
        ),
    }
}
