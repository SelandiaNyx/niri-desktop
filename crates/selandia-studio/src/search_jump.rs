//! Instant `Ctrl+K` Bilingual Command & Setting Jump Bar catalog and fuzzy ranker.
//!
//! Indexes all 6 Spatial Domains, every Studio card/setting (`zh_CN` + `en_US`),
//! all 6 curated `DesignPreset`s, and all live-parsed `NiriKeybind` chords.

use selandia_design::all_presets;
use selandia_ipc::StudioTab;
use selandia_sys::NiriKeybind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpAction {
    /// Switch to `tab` and scroll/flash `card_id` (if `Some`).
    NavigateCard {
        tab: StudioTab,
        card_id: &'static str,
    },
    /// Jump to `VisualThemes` and immediately apply `preset_id`.
    ApplyThemePreset {
        preset_id: &'static str,
    },
    /// Jump to `KeybindsConfig` and pre-fill the keybind search filter with `chord`.
    InspectKeybind {
        chord: String,
    },
}

#[derive(Debug, Clone)]
pub struct JumpItem {
    pub title_zh: String,
    pub title_en: String,
    pub subtitle: String,
    pub badge: String,
    pub keywords: String,
    pub tab: StudioTab,
    pub action: JumpAction,
}

#[derive(Debug, Clone)]
pub struct ScoredJumpItem {
    pub item: JumpItem,
    pub score: i64,
}

/// Build the full bilingual searchable catalog for `Ctrl+K`.
pub fn build_jump_catalog(keybinds: &[NiriKeybind]) -> Vec<JumpItem> {
    let mut catalog = Vec::with_capacity(64 + keybinds.len());

    // 1. Core Setting Cards across all 6 Orthogonal Domains
    let static_cards: &[(
        StudioTab,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    )] = &[
        (
            StudioTab::VisualThemes,
            "visual-archetypes",
            "结构几何原型切换",
            "Structural Archetype Cards",
            "48px 建筑锐利 / 52px 柔和悬浮 / 44px 工业切角实时变形",
            "archetype crisp soft tactile chamfer geometry corner radius rail width 结构 原型 圆角 侧栏宽度",
        ),
        (
            StudioTab::VisualThemes,
            "visual-presets",
            "色彩预设、护眼与停靠边",
            "Editorial Presets, Eye-Care & Dock Edge",
            "6 款 WCAG AAA 主题 × 深浅色 × 护眼模式 × Nyx Rail 左/右/顶边缘",
            "theme palette dark light eye care comfort warm dock edge left right top niri alacritty gtk fcitx5 主题 配色 深色 浅色 护眼 停靠",
        ),
        (
            StudioTab::VisualThemes,
            "visual-wallpapers",
            "壁纸工坊与动态轮播",
            "Wallpaper Studio Grid & Cycle",
            "异步缩略图画廊、Steam Workshop 缓存帧与一键切换壁纸",
            "wallpaper background gallery cycle workshop picture 壁纸 背景 画廊 轮播 切换",
        ),
        (
            StudioTab::DisplayLayout,
            "display-canvas",
            "多显示器空间画布与刷新率",
            "Multi-Monitor Spatial Canvas, Scale & VRR",
            "DP-6 3840x2160@160Hz · 1.25x 分数缩放 · VRR 可变刷新率 · 10秒防黑屏回退",
            "display monitor resolution refresh 160hz 4k fractional scale 1.25 vrr freesync adaptive sync revert 显示器 分辨率 刷新率 缩放 可变刷新率",
        ),
        (
            StudioTab::DisplayLayout,
            "display-luminance",
            "硬件亮度与色温夜灯",
            "DDC/CI Hardware Brightness & Kelvin Night Light",
            "libddcutil VCP 0x10 硬件背光控制与 2500K–6500K 护眼色温",
            "brightness luminance ddc backlight night light kelvin warm 2500k 4200k 6500k 亮度 背光 夜灯 色温 蓝光",
        ),
        (
            StudioTab::DisplayLayout,
            "display-tiling",
            "Niri 滚动视口与列宽比例",
            "Niri Scrolling Column Proportions & Gaps",
            "预设列宽 (1/3, 1/2, 2/3, Full)、窗口间距 Gaps 与焦点环宽度",
            "niri scrolling column proportion gaps focus ring tiling 平铺 滚动 列宽 间距 焦点环",
        ),
        (
            StudioTab::AudioStreams,
            "audio-master",
            "主输出设备与 150% 超分音量",
            "Output Sinks & 150% Over-Amplification",
            "PipeWire 输出声卡路由、主音量推子与 150% 增益上限开关",
            "audio sound speaker headphone sink volume mute 150% overamp 音频 声音 扬声器 耳机 音量 静音 超分",
        ),
        (
            StudioTab::AudioStreams,
            "audio-input-quantum",
            "麦克风输入与 PipeWire 低延迟 Quantum",
            "Input Sources & PipeWire Clock Quantum",
            "输入源选择、麦克风硬件静音与 256 / 512 / 1024 采样缓冲帧切换",
            "microphone mic input source pipewire quantum latency 256 512 1024 48khz 麦克风 录音 延迟 缓冲",
        ),
        (
            StudioTab::AudioStreams,
            "audio-mixer",
            "应用独立混音与输出路由",
            "Per-Application Stream Mixer",
            "每个正在播放应用的独立音量滑杆、静音与目标声卡热切换",
            "mixer stream app sink-input per-app routing 混音 应用音量 音频流 路由",
        ),
        (
            StudioTab::NetworkBluetooth,
            "net-wifi",
            "Wi-Fi 无线网络、信号扫描与 VPN",
            "NetworkManager Wi-Fi Scan & VPN Telemetry",
            "Wi-Fi 开关、信号强度排序 SSID 列表、WPA2/WPA3 连接与 Tailscale/VPN 状态",
            "network wifi wireless ssid scan wpa2 wpa3 ethernet vpn tailscale wireguard 网络 无线 连接 扫描",
        ),
        (
            StudioTab::NetworkBluetooth,
            "net-bluetooth",
            "BlueZ 蓝牙适配器与设备电量",
            "BlueZ Bluetooth Pairing & Battery Pills",
            "hci0 蓝牙电源、外设扫描、配对设备一键重连与 org.bluez.Battery1 电量百分比",
            "bluetooth bluez hci0 pair headphone mouse controller battery 蓝牙 配对 耳机 手柄 电量",
        ),
        (
            StudioTab::PerformanceHardware,
            "perf-modes",
            "四档性能引擎与游戏自动感知",
            "4-Stage PerfMode & Auto-Gaming Orchestrator",
            "Eco / Balanced / Performance / Gaming 四档切换与全屏游戏自动提频",
            "performance power profile eco balanced gaming auto ppd 性能 电源 节能 平衡 游戏 自动提频",
        ),
        (
            StudioTab::PerformanceHardware,
            "perf-cockpit",
            "酷睿 Ultra 7 与锐炫 Arc B580 实时遥测舱",
            "Core Ultra 7 270K Plus & Intel Arc B580 (xe) Cockpit",
            "Cairo 平滑面积曲线、11.93 GiB 精确显存 ioctl、fdinfo 引擎负载、实时功耗与风扇转速",
            "cpu gpu intel core ultra arc b580 xe vram drm ioctl fdinfo watts temp fan sparkline 处理器 显卡 锐炫 显存 温度 功耗 风扇",
        ),
        (
            StudioTab::PerformanceHardware,
            "perf-storage",
            "DDR5 内存、ZRAM 与 NVMe 温度监控",
            "Memory, Swap & NVMe Storage Thermals",
            "物理内存/交换分区占用条、磁盘空间与 NVMe / SPD5118 传感器温度",
            "ram memory swap zram disk nvme ssd temperature 内存 交换 磁盘 硬盘 固态 温度",
        ),
        (
            StudioTab::KeybindsConfig,
            "keybinds-table",
            "可视化快捷键和弦检索表",
            "Visual Keybind Chord Cheat Sheet",
            "实时解析 niri/conf/binds/*.kdl，<kbd> 键帽徽章与中英双语模糊过滤",
            "keybinds shortcuts hotkeys kbd mod Bindings 快捷键 热键 键位 绑定",
        ),
        (
            StudioTab::KeybindsConfig,
            "kdl-inspector",
            "Niri KDL 模块化配置检视与原子校验保存",
            "Validated Niri KDL Inspector & Atomic Editor",
            "浏览编辑 niri/*.kdl，实时调用 niri validate -c 校验并在错误时自动回滚",
            "kdl config editor validate niri syntax atomic save 配置 编辑器 校验 保存",
        ),
        (
            StudioTab::KeybindsConfig,
            "kdl-snapshots",
            "配置时间点快照与一键回滚",
            "Transactional Config Snapshot Manager",
            "创建带标签的 Niri 配置快照，校验通过后原子级无损恢复",
            "snapshot backup restore rollback recovery 快照 备份 恢复 回滚",
        ),
    ];

    for &(tab, card_id, zh, en, sub, kw) in static_cards {
        catalog.push(JumpItem {
            title_zh: zh.to_string(),
            title_en: en.to_string(),
            subtitle: sub.to_string(),
            badge: domain_short_badge(tab).to_string(),
            keywords: kw.to_string(),
            tab,
            action: JumpAction::NavigateCard { tab, card_id },
        });
    }

    // 2. All 6 Curated Design Presets
    for preset in all_presets() {
        catalog.push(JumpItem {
            title_zh: format!("应用主题预设：{}", preset.label_zh),
            title_en: preset.label_en.to_string(),
            subtitle: preset.tagline_en.to_string(),
            badge: "THEME".to_string(),
            keywords: format!(
                "{} {} {} {:?} preset theme 主题 预设",
                preset.id, preset.label_zh, preset.label_en, preset.corner_profile
            ),
            tab: StudioTab::VisualThemes,
            action: JumpAction::ApplyThemePreset {
                preset_id: preset.id,
            },
        });
    }

    // 3. Live Niri Keybinds
    for kb in keybinds {
        let human = kb
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&kb.action);
        catalog.push(JumpItem {
            title_zh: format!("快捷键 {} · {}", kb.chord, human),
            title_en: kb.action.clone(),
            subtitle: format!("分类: {} · 动作: {}", kb.category, kb.action),
            badge: kb.chord.clone(),
            keywords: format!(
                "{} {} {} {} keybind shortcut 快捷键",
                kb.chord,
                kb.category,
                kb.action,
                kb.title.as_deref().unwrap_or("")
            ),
            tab: StudioTab::KeybindsConfig,
            action: JumpAction::InspectKeybind {
                chord: kb.chord.clone(),
            },
        });
    }

    catalog
}

pub const fn domain_short_badge(tab: StudioTab) -> &'static str {
    match tab {
        StudioTab::VisualThemes => "01 · VISUAL",
        StudioTab::DisplayLayout => "02 · DISPLAY",
        StudioTab::AudioStreams => "03 · AUDIO",
        StudioTab::NetworkBluetooth => "04 · NET/BT",
        StudioTab::PerformanceHardware => "05 · PERF/XE",
        StudioTab::KeybindsConfig => "06 · KDL/KEYS",
    }
}

/// Filter and rank `catalog` against a bilingual fuzzy query (`""` returns top curated cards).
pub fn search_jump_catalog(catalog: &[JumpItem], query: &str, limit: usize) -> Vec<ScoredJumpItem> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return catalog
            .iter()
            .take(limit)
            .enumerate()
            .map(|(idx, item)| ScoredJumpItem {
                item: item.clone(),
                score: 1000 - (idx as i64),
            })
            .collect();
    }

    let tokens: Vec<&str> = q.split_whitespace().filter(|t| !t.is_empty()).collect();
    let mut results = Vec::new();

    for item in catalog {
        let mut total_score = 0_i64;
        let mut matched_all = true;

        for tok in &tokens {
            let s = best_token_score(item, tok);
            if s <= 0 {
                matched_all = false;
                break;
            }
            total_score += s;
        }

        if matched_all && total_score > 0 {
            // Slight boost for direct Studio cards & presets over raw keybind rows on ties
            if !matches!(item.action, JumpAction::InspectKeybind { .. }) {
                total_score += 25;
            }
            results.push(ScoredJumpItem {
                item: item.clone(),
                score: total_score,
            });
        }
    }

    results.sort_by_key(|a| std::cmp::Reverse(a.score));
    results.truncate(limit);
    results
}

fn best_token_score(item: &JumpItem, tok: &str) -> i64 {
    let fields = [
        (&item.title_zh, 150_i64),
        (&item.title_en, 145),
        (&item.badge, 140),
        (&item.keywords, 110),
        (&item.subtitle, 90),
    ];

    let mut best = 0_i64;
    for (field, weight) in fields {
        let lower = field.to_lowercase();
        if lower == tok {
            best = best.max(weight + 120);
        } else if lower.starts_with(tok) {
            best = best.max(weight + 80);
        } else if lower.contains(tok) {
            best = best.max(weight + 40);
        } else if is_subsequence(tok, &lower) {
            best = best.max(weight / 2);
        }
    }
    best
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    if needle.chars().count() < 2 {
        return false;
    }
    let mut n_iter = needle.chars();
    let Some(mut target) = n_iter.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match n_iter.next() {
                Some(next_c) => target = next_c,
                None => return true,
            }
        }
    }
    false
}
