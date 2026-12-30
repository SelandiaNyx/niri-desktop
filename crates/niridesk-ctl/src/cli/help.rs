//! Localized (`en_US` / `zh_CN`) CLI help banners for `niridesk-ctl`.

use niridesk_ipc::UiLocale;

pub const HELP_TEXT: &str = "\
niridesk-ctl — Sub-millisecond native desktop controller & chaos monkey harness

USAGE:
  niridesk-ctl [--json] [--socket <path>] <SUBCOMMAND> [ARGS...]

SURFACES & 10 STUDIO DOMAINS:
  launcher [open|close|toggle]          Toggle Omni-Ray application launcher (Mod+Space)
  windows                               Open Omni-Ray directly in Windows switcher (Mod+Ctrl+Space)
  commands                              Open Omni-Ray Command Palette with > prefix (Mod+P)
  clipboard [open|close|toggle]         Toggle Omni-Ray visual clipboard (Mod+V)
  clipboard-clear                       Clear unpinned clipboard history (Mod+Shift+V)
  ai [open|close|toggle]                Toggle AI Assistant Drawer (Mod+A)
  quick [open|close|toggle]             Toggle Quick Control Deck (Mod+Shift+A)
  control | studio [tab] [--card <id>] Toggle NiriDesk Studio (Mod+I), or jump directly to a card
    Pages:   home (overview), appearance, wallpapers, display-input, audio-capture, network-remote,
             performance-gaming, storage-services, packages-security,
             notifications-keybinds, configs-audit
  notifications | notification-toggle   Toggle Notification & Calendar Drawer (Mod+N)
  notifications-clear                   Dismiss all notifications
  dnd                                   Toggle Do Not Disturb focus mode
  theme-toggle                          Flip Dark/Light theme polarity live (Mod+Alt+D)
  night-light-toggle                    Toggle Night Light warm filter live (Mod+Alt+N)
  mode <focus|gaming|presentation|eco|undo>
                                        Review a scene or its undo in Studio before applying
  power                                 Open Tactile Power Overlay (Ctrl+Alt+Delete)
  surface <name> [open|close|toggle]    Control any named shell surface directly
  bar-toggle                            Toggle Spatial Rail auto-hide (Mod+J)
  dock-edge <left|right|top|bottom>     Move Spatial Rail to left, right, top, or bottom edge
  rail-style <floating_islands|unified_spine> [--telemetry|--no-telemetry]
                                        Switch multi-island or classic unified Spatial Rail layout
  locale <zh_CN|en_US|toggle>           Switch desktop UI language live
  osd <kind> [value]                    Show non-focus-stealing Micro-OSD

CAPTURE, HARDWARE, MEDIA & THEMES:
  ocr                                   Capture region screen OCR to clipboard (Mod+Shift+O)
  record [toggle|status]                Toggle hardware screen recording or query status (Mod+Shift+R)
  cast [status|window <id>|monitor <out>|clear|stop <session-id>|stop-all]
                                        Retarget or blank all dynamic Niri streams, including paused streams
                                        Stop a whole PipeWire session. Check remote input separately
  workspace rename <name> [--workspace <ref>] | unname [ref]
                                        Temporarily rename a runtime Niri workspace (non-persistent)
  overview-toggle                       Toggle Niri native Overview mode
  color-pick [--format hex|rgb|hsl]     Pick screen pixel via Niri, copy color & show swatch OSD
  volume <up|down|set|mute|mic> [step]  Step/set PipeWire sink volume or toggle mute/mic
  brightness <up|down|set> [step]       Selected display, set 1–100%
  media <play-pause|next|previous|stop> Dispatch MPRIS playback command
  perf-cycle                            Cycle Eco -> Balanced -> Performance -> Gaming (Mod+Ctrl+P)
  perf-set <eco|balanced|performance|gaming> [manual|auto]
  perf-toggle-auto | perf-restore-auto  Toggle or re-enable automatic game performance mode
  perf-status                           Print selected performance mode and automatic switching
  idle-toggle                           Toggle Wayland idle inhibitor (Mod+Ctrl+I)
  wallpaper [cycle|set <path>|reload-display]
                                        Cycle playlist, set wallpaper, or reload display prefs (Mod+Ctrl+T)
  reload | theme-reload [--preset <id>] [--dark|--light] [--edge <left|right|top|bottom>]
                        [--eye-care <standard|comfort|night_warm>]
                        [--corner <architectural_crisp|soft_tactile|technical_chamfer>]
                        [--locale <zh_CN|en_US>] [--opacity <0.65..1.0>|--clear-opacity]
                        [--font-scale <0.85..1.35>] [--reduced-motion|--no-reduced-motion]

SESSION, APPS & INTROSPECTION:
  lock                                  Lock via daemon or fallback directly to niridesk-lock (Mod+L)
  launch <terminal|files|browser|editor|input|audio|network|bluetooth>
                                        Direct execvp of preferred installed application or Studio tab
  status | ping | events [--count <n>]  Inspect daemon health or watch live IPC events
  doctor [--bundle <path.tar.gz>] [--no-journal] [--journal-lines <1..500>]
                                        Export a new summary file. Review before sharing.
                                        For bundles, --journal-lines enables counts only.
  monkey [--seed <u64>] [--rounds <u32>] [--wayland-input] [--report <path.json>]
                                        Run all five stages in an isolated test session
  completions <bash|fish|zsh>           Generate native shell completion script
";

/// Pure-Chinese usage help text (`UiLocale::ZhCn`).
pub const HELP_TEXT_ZH: &str = "\
NiriDesk 原生桌面命令行控制器

用法：
  niridesk-ctl [--json] [--socket <路径>] <子命令> [参数...]

桌面浮层与 10 大系统设置域：
  launcher        切换 Omni-Ray 应用启动器 (Mod+Space)
  windows         直开 Omni-Ray 窗口切换视图 (Mod+Ctrl+Space)
  commands        直开 Omni-Ray 命令面板 (Mod+P)
  clipboard       切换剪贴板历史面板 (Mod+V)
  clipboard-clear 清空未固定剪贴板记录 (Mod+Shift+V)
  ai              切换 AI 助手侧栏 (Mod+A)
  quick           切换快捷控制面板 (Mod+Shift+A)
  studio          打开 Studio 系统设置工作台或直达指定设置卡片 (Mod+I)
  notifications       切换通知与日历抽屉 (Mod+N)
  notifications-clear 清空全部历史通知
  dnd                 切换勿扰模式
  theme-toggle        即时切换深浅色主题 (Mod+Alt+D)
  night-light-toggle  即时切换护眼夜览滤镜 (Mod+Alt+N)
  mode                在控制中心审阅场景或撤销内容，确认后生效
  power               打开电源会话菜单 (Ctrl+Alt+Delete)
  surface             按名称直接打开、关闭或切换浮层界面
  bar-toggle          切换 空间侧栏显示或自动隐藏 (Mod+J)
  dock-edge           切换侧栏停靠边缘（左侧、右侧、顶部、底部）
  rail-style          切换多段悬浮岛或经典贯通式侧栏形态
  locale              即时切换界面语言（简体中文 / English）
  osd                 显示非抢占焦点微提示浮层

录屏识字、硬件、媒体与主题：
  ocr                 选区离线屏幕识字并写入剪贴板 (Mod+Shift+O)
  record              切换 GPU 硬件录屏或查看录制状态 (Mod+Shift+R)
  cast [status|window <编号>|monitor <显示器>|clear|stop <会话编号>|stop-all]
                      选择或清空全部动态共享目标，含暂停的流。按会话停止，远程输入权限需单独核实
  workspace           临时重命名或清除当前会话工作区名称
  overview-toggle     切换 Niri 原生总览视图
  color-pick          Niri 原生屏幕像素取色 (Mod+Shift+C)
  volume              调节 PipeWire 音量或静音开关
  brightness          调节所选屏幕亮度，设定范围 1% 至 100%
  media               发送 MPRIS 媒体播放控制指令
  perf-cycle          循环切换四档性能模式 (Mod+Ctrl+P)
  perf-set            指定性能档位及手动或自动切换模式
  perf-toggle-auto    切换自动游戏性能识别开关 (Mod+Ctrl+Shift+P)
  perf-status         查询性能档位和自动切换设置
  idle-toggle         切换 Wayland 空闲常亮唤醒锁 (Mod+Ctrl+I)
  wallpaper           切换壁纸、指定路径或重载壁纸显示参数 (Mod+Ctrl+T)
  reload              热重载桌面组件、主题配置与合成器规则 (Mod+Ctrl+R)
  theme-reload        热重载 19 套 WCAG AAA 主题预设、停靠边缘、语言、透明度与字号缩放

会话、启动与诊断：
  lock            锁定会话或回退直调原生锁屏 (Mod+L)
  launch          启动首选终端、文件管理器、浏览器、编辑器或 Fcitx5 配置
  status | ping   查询守护进程实时状态快照与通信延迟
  events          订阅实时 IPC 事件流
  doctor          只读诊断。用 --bundle 新建诊断摘要包，分享前请先检查。
                  导出时仅指定 --journal-lines 才统计警告数量，不含日志正文。
  monkey          在隔离会话中运行五阶段桌面压力测试
  completions     生成指定终端环境的自动补全脚本（bash / fish / zsh）
";

/// Return single-language usage text matching `locale`.
pub const fn help_text_for_locale(locale: UiLocale) -> &'static str {
    match locale {
        UiLocale::ZhCn => HELP_TEXT_ZH,
        UiLocale::EnUs => HELP_TEXT,
    }
}
