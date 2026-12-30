//! Localized scope, failure and receipt descriptions. User-controlled values
//! are rendered only in the plain-text preview, never error toasts.

use super::{Key, Mode, Problem, Target, Value};
use crate::desktop_settings::Issue;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::theme_publication::{DesktopField, DesktopFile, Issue as FileIssue};

pub(super) fn title(key: Key, l: UiLocale) -> &'static str {
    match key {
        Key::Font => tr(l, "界面字体", "Interface font"),
        Key::Mono => tr(l, "等宽字体", "Monospace font"),
        Key::Icons => tr(l, "图标主题", "Icon theme"),
        Key::Cursor => tr(l, "指针主题", "Cursor theme"),
        Key::Size => tr(l, "指针大小", "Cursor size"),
        Key::Animations => tr(l, "启用动画", "Enable animations"),
        Key::Contrast => tr(l, "高对比度", "High contrast"),
        Key::TextScale => tr(l, "文字缩放", "Text scale"),
        Key::Reduced => tr(l, "减弱动效偏好", "Reduced motion preference"),
    }
}
pub(super) fn name(t: Target, l: UiLocale) -> &'static str {
    match t {
        Target::Local => tr(l, "本桌面偏好", "NiriDesk preferences"),
        Target::File(DesktopFile::Gtk3) => tr(l, "应用默认值（GTK 3）", "GTK 3 defaults"),
        Target::File(DesktopFile::Gtk4) => tr(l, "应用默认值（GTK 4）", "GTK 4 defaults"),
        Target::File(DesktopFile::Niri) => tr(l, "合成器配置", "Niri configuration"),
        Target::Session => tr(l, "会话应用偏好", "GSettings preferences"),
    }
}
pub(super) fn scope(t: Target, key: Key, l: UiLocale) -> &'static str {
    match t {
        Target::Local if key == Key::Font => tr(
            l,
            "更改本桌面的界面字体。字号供已订阅的应用配置使用。已启用的主题同步会继续运行。",
            "Updates the desktop typeface. Point size is used by subscribed application settings. Existing theme subscriptions remain active.",
        ),
        Target::Local => tr(
            l,
            "更改本桌面偏好，并继续更新已订阅的主题文件。仅可撤销这个偏好文件最近一次匹配的更改。",
            "Updates NiriDesk and existing theme subscriptions. Only the latest matching edit in this preferences file can be undone.",
        ),
        Target::File(DesktopFile::Niri) if key == Key::Animations => tr(
            l,
            "只切换合成器配置中的全局禁用标志，保留各动画曲线。其他配置仍可限制动画，当前会话可能需要重新载入。",
            "Changes the global off flag in the Niri settings file, preserving animation curves. Other files may restrict motion. A reload may be needed.",
        ),
        Target::File(DesktopFile::Niri) => tr(
            l,
            "修改合成器的指针配置。重载后，新启动的子程序也可能继承此设置。其他配置仍可能覆盖它。",
            "Changes the Niri pointer setting. Newly launched children may inherit it after reload. Other files may override it.",
        ),
        Target::File(_) => tr(
            l,
            "更新此版本工具包的默认值。桌面门户或应用设置可能优先，重新打开应用后再检查。",
            "Changes defaults for this GTK version. Portal or application settings can take precedence. Reopen apps to check.",
        ),
        Target::Session => tr(
            l,
            "仅适用于读取此设置的应用。预览会连接会话总线，保存可能启动本地设置服务。此卡关闭前可逐项撤销。",
            "Affects apps using this preference. Review connects to the session bus. Saving may start the local settings service. Per-key undo lasts while this card is open.",
        ),
    }
}
pub(super) fn flag(on: bool, l: UiLocale) -> &'static str {
    if on {
        tr(l, "开启", "On")
    } else {
        tr(l, "关闭", "Off")
    }
}
pub(super) fn value(key: Key, v: &Value, l: UiLocale) -> String {
    match v {
        Value::Name(s) if key == Key::Reduced && s == "reduce" => tr(l, "减少", "Reduce").into(),
        Value::Name(s) if key == Key::Reduced && s == "no-preference" => {
            tr(l, "无偏好", "No preference").into()
        }
        Value::Name(s) if s.is_empty() => tr(l, "空值", "Empty").into(),
        Value::Name(s) => s.clone(),
        Value::Size(n) => format!("{n} {}", tr(l, "像素", "px")),
        Value::Flag(enabled) => flag(*enabled, l).into(),
        Value::Scale(bits) => format!("{}%", f64::from_bits(*bits) * 100.0),
    }
}
pub(super) fn file_value(
    field: DesktopField,
    file: DesktopFile,
    v: Option<&str>,
    l: UiLocale,
) -> String {
    match (field, v) {
        (_, None) => tr(l, "未指定", "Unspecified").into(),
        (DesktopField::Animations, Some("1")) if file == DesktopFile::Niri => {
            tr(l, "未在此处禁用", "Not disabled here").into()
        }
        (DesktopField::Animations, Some("1" | "true")) => flag(true, l).into(),
        (DesktopField::Animations, Some("0" | "false")) => flag(false, l).into(),
        (_, Some("")) => tr(l, "空值", "Empty").into(),
        (_, Some(raw)) => raw.to_owned(),
    }
}

pub(super) fn accept(mode: Mode, l: UiLocale) -> &'static str {
    match mode {
        Mode::Save => tr(l, "保存此项", "Save setting"),
        Mode::Undo => tr(l, "撤销此项", "Undo change"),
        Mode::Reset => tr(l, "恢复默认值", "Reset to default"),
    }
}

pub(super) fn complete(t: Target, m: Mode, l: UiLocale) -> &'static str {
    match (t, m) {
        (Target::Session, Mode::Undo) => tr(
            l,
            "已在新的设置连接中核实撤销结果。",
            "Undo verified in a fresh settings connection.",
        ),
        (Target::Session, _) => tr(
            l,
            "已独立回读会话设置。应用可能稍后才会更新。",
            "Verified via a fresh settings connection. Apps may update later.",
        ),
        (_, Mode::Undo) => tr(l, "已回读文件并核实撤销结果。", "File undo verified."),
        _ => tr(
            l,
            "文件已保存并回读。运行中的应用可能尚未更新。",
            "File saved and verified. Running apps may not have updated yet.",
        ),
    }
}

pub(super) fn problem(error: Problem, l: UiLocale) -> &'static str {
    match error {
        Problem::File(FileIssue::LinkedNiri) => tr(
            l,
            "无法核实此部署链接或其目标，已保护源文件。",
            "Could not verify the deployment link or its target. Source file protected.",
        ),
        Problem::File(FileIssue::Custom) => tr(
            l,
            "存在歧义、重复字段或不支持的格式，已保留原文。",
            "Ambiguous, duplicate or unsupported settings. Original preserved.",
        ),
        Problem::File(FileIssue::InvalidTheme) => tr(
            l,
            "字段或完整配置未通过校验，已保留原文。",
            "The setting or full configuration failed validation. Original preserved.",
        ),
        Problem::File(
            FileIssue::UnsafeFile | FileIssue::UnsafeRecord | FileIssue::MissingAsset,
        ) => tr(
            l,
            "无法核实文件、历史记录或配置引用关系，已停止。",
            "Cannot verify the file, history or active configuration references.",
        ),
        Problem::Session(Issue::Offline) => tr(
            l,
            "未找到可信的本地会话连接。仍可单独预览文件。",
            "No verified local session connection. File reviews remain available.",
        ),
        Problem::Session(Issue::Backend) => tr(
            l,
            "此会话未使用可核实的持久设置服务，已停止。",
            "This session has no verified persistent dconf backend.",
        ),
        Problem::Session(Issue::Missing) => tr(
            l,
            "本机设置服务未提供此偏好。",
            "This preference is unavailable on this system.",
        ),
        Problem::Session(Issue::Locked) => tr(
            l,
            "此项被锁定或没有写入权限。",
            "This preference is locked or read-only.",
        ),
        Problem::Session(Issue::Unsupported) => tr(
            l,
            "现有值或新值超出可逆范围，已保留原值。",
            "The current or proposed value cannot be safely restored.",
        ),
        Problem::NoHistory => tr(
            l,
            "没有匹配的撤销记录。若最近更改的是其他项目，请从该项目撤销。",
            "No matching undo. If another setting changed most recently, undo it there.",
        ),
        Problem::Same => tr(
            l,
            "目标值已匹配，无需写入。",
            "This value already matches. No write needed.",
        ),
        Problem::Unavailable => tr(l, "请先选择可用的项目。", "Choose an available item first."),
        Problem::Stale
        | Problem::Session(Issue::Changed)
        | Problem::File(FileIssue::Changed | FileIssue::Busy) => tr(
            l,
            "配置已变化或正在更新。请刷新后重新预览。",
            "Settings changed or are busy. Refresh and review again.",
        ),
        Problem::Unverified
        | Problem::File(FileIssue::Unverified)
        | Problem::Session(Issue::Unverified) => tr(
            l,
            "无法核实操作结果。请重新预览当前值，系统不会自动重试。",
            "Could not verify the result. Review the current value. No automatic retry.",
        ),
    }
}
