//! Static `Ctrl+K` jump-bar card specs for Domain 9 (`Notifications, Keybinds & Window Rules`).
//!
//! - **What this file owns**: Ordered `StaticCardSpec` entries for
//!   `StudioTab::NotificationsKeybinds`.
//! - **Does NOT own**: Catalog assembly (`mod.rs`), ranking logic, or widget registration.
//! - **Purity invariant**: Every `zh`/`en` title and subtitle must remain single-language pure.

use niridesk_ipc::StudioTab;

use super::super::model_and_search::StaticCardSpec;

pub(super) const CARDS: &[StaticCardSpec] = &[
    // Domain 9: Notifications, Keybinds & Window Rules
    StaticCardSpec {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "notif-rules",
        zh: "应用级通知过滤、搜索与紧急度规则",
        en: "Per-App Notification Search, Regex & Urgency Rules",
        sub_zh: "添加、启用或删除按应用与标题匹配的通知规则，并在通知抽屉按 Ctrl+F 实时搜索筛选",
        sub_en: "Create, toggle, and delete regex notification rules and filter drawer notifications live with Ctrl+F",
        kw: "notifications rules dnd mute ignore urgency regex search filter ctrl+f 通知 勿扰 规则 过滤 紧急度 搜索 筛选",
    },
    StaticCardSpec {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "notif-history",
        zh: "最近通知历史与测试触发器",
        en: "Recent Notification History & Rule Tester",
        sub_zh: "查看本地 SQLite 通知归档记录，并一键发送测试桌面通知验证过滤与紧急度规则",
        sub_en: "Inspect recent SQLite notification history and send live test notifications to verify filter rules",
        kw: "notification history sqlite archive test notification dbus notify-send 通知历史 历史记录 测试通知 发送通知",
    },
    StaticCardSpec {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "keybinds-table",
        zh: "全局快捷键矩阵与自定义快捷键管理",
        en: "Global Keybind Matrix & Custom Shortcut Manager",
        sub_zh: "检索全部 Niri 快捷键组合，并可视化新增或删除带冲突提示的自定义快捷键",
        sub_en: "Search all Niri shortcuts and visually add or remove validated custom keybinds with live conflict hints",
        kw: "keybinds shortcuts hotkeys kbd mod bindings custom conflict add edit delete 快捷键 热键 键位 绑定 自定义快捷键 冲突提示 新增",
    },
    StaticCardSpec {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "niri-window-rules",
        zh: "Niri 应用窗口规则与防录屏隐私",
        en: "Visual Niri Custom Window Rules & Screencast Privacy",
        sub_zh: "可视化定制应用默认悬浮、最大化、全屏、透明度、列宽比例、目标工作区与防录屏隐私屏蔽",
        sub_en: "Configure per-app floating, maximized, fullscreen, opacity, column width, workspace, and screencast privacy rules",
        kw: "window rules niri floating maximized fullscreen opacity screencast privacy block-out workspace kdl 窗口规则 应用窗口 悬浮 全屏 透明度 列宽 防录屏 隐私",
    },
    StaticCardSpec {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "niri-live-windows",
        zh: "运行中窗口快速提取规则",
        en: "Live Running Window Rule Picker",
        sub_zh: "从当前打开的窗口一键抓取应用标识并填充到窗口规则编辑器",
        sub_en: "Pick any open window to fill its app ID into the window rule editor",
        kw: "niri-live-windows live windows picker rule app_id 运行中窗口 窗口拾取",
    },
];
