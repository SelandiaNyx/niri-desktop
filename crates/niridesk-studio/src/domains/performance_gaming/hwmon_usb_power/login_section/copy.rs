//! User-facing policy labels. Separate explicit file values from live
//! observations. None of these readings predicts that an event will execute.

use super::{Action, Change, Inhibitors, Key, Loaded, Problem, Review, Runtime, UiLocale, tr};

pub(super) fn problem(loc: UiLocale, issue: Problem) -> &'static str {
    match issue {
        Problem::Unavailable => tr(
            loc,
            "未找到标准登录服务配置目录。",
            "The standard login configuration directory is missing.",
        ),
        Problem::Unsafe => tr(
            loc,
            "配置路径或权限无法核实。为保护现有设置，不能写入。",
            "Configuration paths or permissions could not be verified. Editing is disabled.",
        ),
        Problem::Ambiguous => tr(
            loc,
            "检测到同名冲突或重复设置。保留现有文件。",
            "Conflicting files or duplicate settings were found. Existing files are preserved.",
        ),
        Problem::Private => tr(
            loc,
            "配置可能含有私密信息，已隐藏并禁止修改。",
            "Potentially private configuration is hidden and protected.",
        ),
        Problem::Unsupported => tr(
            loc,
            "此设置使用了不支持的格式或动作，仅供查看。",
            "This format or action is unsupported. View only.",
        ),
        Problem::Overridden => tr(
            loc,
            "后加载的配置接管了这一项，仅供查看。",
            "A later file overrides this setting. View only.",
        ),
        Problem::NoChange => tr(
            loc,
            "没有可核实的更改。",
            "No verifiable change is available.",
        ),
        Problem::Changed => tr(
            loc,
            "配置或撤销记录已变化，请重新检查。",
            "The configuration or undo record changed. Check again.",
        ),
        Problem::Cancelled => tr(loc, "已取消授权。", "Authorization was cancelled."),
        Problem::HelperUnavailable => tr(
            loc,
            "未找到可信的配置助手。",
            "A trusted configuration helper is unavailable.",
        ),
        Problem::Unconfirmed => tr(
            loc,
            "无法核实文件是否已保存，请重新检查后再操作。",
            "The file could not be verified after saving. Check again before retrying.",
        ),
        Problem::Failed => tr(
            loc,
            "操作未能完成，请重新检查。",
            "The operation could not be completed. Check again.",
        ),
    }
}

pub(super) fn key(loc: UiLocale, value: Key) -> &'static str {
    match value {
        Key::Power => tr(loc, "短按电源键", "Power key press"),
        Key::LongPress => tr(loc, "长按电源键", "Power key long press"),
        Key::Lid => tr(loc, "常规合盖", "Normal lid close"),
        Key::External => tr(loc, "接入外部电源时合盖", "Lid close on external power"),
        Key::Docked => tr(loc, "接入扩展坞时合盖", "Lid close while docked"),
    }
}

pub(super) fn action(loc: UiLocale, value: Action) -> &'static str {
    match value {
        Action::Ignore => tr(loc, "忽略", "Ignore"),
        Action::Poweroff => tr(loc, "关机", "Power off"),
        Action::Suspend => tr(loc, "挂起", "Suspend"),
        Action::Hibernate => tr(loc, "休眠", "Hibernate"),
        Action::Lock => tr(loc, "锁定会话", "Lock sessions"),
        Action::Reboot => tr(loc, "重启", "Restart"),
        Action::Halt => tr(loc, "停机", "Halt"),
        Action::Kexec => tr(loc, "切换内核", "Switch kernel"),
        Action::HybridSleep => tr(loc, "混合睡眠", "Hybrid sleep"),
        Action::SuspendThenHibernate => tr(loc, "先挂起后休眠", "Suspend then hibernate"),
        Action::Sleep => tr(loc, "系统选择睡眠方式", "System-selected sleep"),
        Action::FactoryReset => tr(loc, "恢复出厂设置", "Factory reset"),
        Action::SecureAttentionKey => tr(loc, "安全注意键", "Secure attention key"),
    }
}

fn configured(loc: UiLocale, value: Option<Action>) -> &'static str {
    value.map_or(tr(loc, "未明确设置", "Not explicitly set"), |a| {
        action(loc, a)
    })
}

pub(super) fn comparison(
    loc: UiLocale,
    file: Option<&Review>,
    live: Option<Runtime>,
    field: Key,
) -> String {
    let saved = match file {
        Some(review) => configured(loc, review.configured(field)),
        None => tr(loc, "无法核实", "Unverified"),
    };
    let loaded = match live.map(|v| v.action(field)).unwrap_or_default() {
        Loaded::Unknown => tr(loc, "未知", "Unknown"),
        Loaded::InheritLid => tr(loc, "沿用常规合盖", "Use normal lid action"),
        Loaded::Action(value) => action(loc, value),
    };
    format!(
        "{} {}   ·   {} {}",
        tr(loc, "标准配置", "Files"),
        saved,
        tr(loc, "已加载", "Loaded"),
        loaded
    )
}

pub(super) fn inhibited(loc: UiLocale, fields: Option<Inhibitors>) -> String {
    let Some(fields) = fields else {
        return tr(loc, "未知", "Unknown").to_owned();
    };
    let mut active = Vec::new();
    for (present, label) in [
        (fields.power, tr(loc, "电源键", "power key")),
        (fields.lid, tr(loc, "合盖", "lid switch")),
        (fields.sleep, tr(loc, "睡眠", "sleep")),
        (fields.shutdown, tr(loc, "关机", "shutdown")),
    ] {
        if present {
            active.push(label);
        }
    }
    if active.is_empty() {
        tr(loc, "未见相关请求", "No matching requests").to_owned()
    } else {
        active.join(tr(loc, "、", ", "))
    }
}

pub(super) fn delegation(loc: UiLocale, live: Option<Runtime>, field: Key) -> Option<&'static str> {
    let current = live?;
    let matches = |entry: Inhibitors| match field {
        Key::Power | Key::LongPress => entry.power,
        _ => entry.lid,
    };
    (current.block.is_some_and(matches) || current.weak.is_some_and(matches)).then(|| {
        tr(
            loc,
            "其他程序可能接管此事件。",
            "Another app may handle this event.",
        )
    })
}

pub(super) fn details(loc: UiLocale, file: Option<&Review>, live: Option<Runtime>) -> String {
    let mut lines = vec![tr(loc, "接入扩展坞时优先采用接坞设置。其他情况下，插电且单独设置了插电动作时采用该动作，否则沿用常规合盖。",
        "The docked action takes precedence. Otherwise an explicit external-power action applies when plugged in. All other cases use the normal lid action.").to_owned()];
    for field in [Key::LongPress, Key::External, Key::Docked] {
        lines.push(format!(
            "{}\n{}",
            key(loc, field),
            comparison(loc, file, live, field)
        ));
    }
    let runtime = live.unwrap_or_default();
    for (name, values) in [
        (tr(loc, "阻止请求", "Block requests"), runtime.block),
        (tr(loc, "弱阻止请求", "Weak block requests"), runtime.weak),
        (tr(loc, "延迟请求", "Delay requests"), runtime.delay),
    ] {
        lines.push(format!("{name}   {}", inhibited(loc, values)));
    }
    lines.push(tr(loc, "这些是检查时的请求。桌面可接管按键或合盖。睡眠和关机请求还受系统策略、硬件支持和应用阻止或延迟请求影响。",
        "This is a snapshot. The desktop may take over the key or lid. Sleep and shutdown also depend on system policy, hardware support and requests to block or delay them.").to_owned());
    lines.join("\n\n")
}

pub(super) fn confirm(loc: UiLocale, change: Change) -> String {
    let mut lines = vec![
        format!("{}\n{}  →  {}", key(loc, change.key), configured(loc, change.configured_before), configured(loc, change.configured_after)),
        tr(loc, "此设置影响所有用户。仅修改所选一项，不会重载或重启服务。登录服务下次读取配置时才可能生效。",
            "Applies to all users. Only the selected setting changes. The running service stays as it is. The change can take effect the next time it reads the configuration.").to_owned(),
    ];
    if change.key == Key::Lid {
        lines.push(tr(loc, "接入外部电源且没有单独设置插电动作时，也会使用此合盖策略。扩展坞策略保持不变。",
            "This lid action also applies when plugged in without an external-power override. Docked policy stays unchanged.").to_owned());
    }
    let warning = match change.configured_after {
        Some(Action::Poweroff) => tr(
            loc,
            "触发关机可能丢失未保存的工作。",
            "Powering off may lose unsaved work.",
        ),
        Some(Action::Suspend | Action::Hibernate) => tr(
            loc,
            "请确认设备支持该睡眠方式。",
            "The device must support this sleep mode.",
        ),
        Some(Action::Lock) => tr(
            loc,
            "会请求锁定所有会话，锁屏仍需桌面支持。",
            "Requests a lock for every session. Desktop support is required.",
        ),
        Some(Action::Ignore) => tr(
            loc,
            "登录服务将忽略此事件，其他程序仍可响应。",
            "The login manager will ignore the event. Other apps can still respond.",
        ),
        _ => tr(
            loc,
            "未明确设置时，登录服务可采用其默认动作。",
            "The login manager can use its default when no action is set.",
        ),
    };
    lines.push(warning.to_owned());
    lines.push(
        if change.remove {
            tr(
                loc,
                "撤销将删除上次新建的独立配置文件。",
                "Undo removes the file created by the last change.",
            )
        } else if change.create {
            tr(
                loc,
                "将新建独立文件。可撤销最近一次更改。",
                "A separate file will be created. You can undo the latest change.",
            )
        } else {
            tr(
                loc,
                "保留其他设置和注释。仅最近一次保存可撤销。",
                "Other settings and comments stay intact. Only the latest save can be undone.",
            )
        }
        .to_owned(),
    );
    let line = |value: Option<Action>| {
        value.map_or_else(
            || tr(loc, "无此项", "Absent").to_owned(),
            |value| action(loc, value).to_owned(),
        )
    };
    lines.push(format!(
        "{}\n{}  →  {}",
        super::PATH,
        line(change.local_before),
        line(change.local_after)
    ));
    lines.join("\n\n")
}
