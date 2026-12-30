//! Domain 4 (`AudioCapture`) and Domain 5 (`NetworkRemote`) Omni-Ray deep-jump entries.
//!
//! # Responsibilities
//! - Declares the 7 `AudioCapture` and 7 `NetworkRemote` static deep-jump descriptors
//!   concatenated into `STUDIO_SETTINGS_CORE` by `super::mod`.
//!
//! # Boundaries
//! - Static compile-time data only; no runtime logic, I/O, or unsafe code.
//! - Every `title_*` and `subtitle_*` string must remain strict single-language copy.

use niridesk_ipc::StudioTab;

use super::StudioSettingEntry;

/// Domain 4: Audio & Capture (7 cards) + Domain 5: Network & Remote (7 cards) Studio setting entries.
pub(super) const ENTRIES_AUDIO_AND_NETWORK: &[StudioSettingEntry] = &[
    // Domain 4: Audio & Capture (7 cards)
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-master",
        icon_name: "audio-speakers-symbolic",
        title_zh: "PipeWire 音频路由与 150% 增益",
        title_en: "PipeWire Routing & 150% Over-Amp",
        subtitle_zh: "切换默认输出扬声器与麦克风，调节主音量及 150% 音量上限",
        subtitle_en: "Switch default sinks and mics, adjust master volume, and toggle 150% boost",
        keywords: "audio master speaker mic sink source volume overamp 音频 扬声器 麦克风 音量",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-card-profiles",
        icon_name: "audio-headphones-symbolic",
        title_zh: "声卡工作模式与蓝牙编码器",
        title_en: "Audio Card Profiles & Bluetooth Codecs",
        subtitle_zh: "预览、切换或撤销设备提供的蓝牙、专业音频与 HDMI/DP 多声道模式",
        subtitle_en: "Review, switch or undo Bluetooth, Pro Audio and HDMI/DP modes offered by the card",
        keywords: "audio-card-profiles ldac aptx aac sbc-xq a2dp hfp hsp bap lc3 msbc cvsd opus faststream bluetooth codec hdmi undo 声卡 蓝牙 编码器 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-echo-cancel",
        icon_name: "audio-input-microphone-symbolic",
        title_zh: "PipeWire WebRTC 降噪与回声消除",
        title_en: "PipeWire WebRTC Echo Cancel & Denoise",
        subtitle_zh: "预览和撤销麦克风降噪与回声消除设置，并检查 EasyEffects",
        subtitle_en: "Review or undo microphone processing settings and check EasyEffects",
        keywords: "audio-echo-cancel webrtc aec noise suppression mic easyeffects 降噪 回声消除",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-input-quantum",
        icon_name: "audio-card-symbolic",
        title_zh: "PipeWire 缓冲与防爆音",
        title_en: "PipeWire buffer and crackle prevention",
        subtitle_zh: "审阅和撤销本次缓冲调整、USB 音频与 PulseAudio 缓冲规则",
        subtitle_en: "Review or undo session, USB and PulseAudio buffer settings",
        keywords: "pipewire quantum latency xrun usb pulseaudio headroom anti crackle undo 延迟 缓冲帧 防爆音 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-mixer",
        icon_name: "multimedia-volume-control-symbolic",
        title_zh: "应用独立混音与音频流路由",
        title_en: "Per-App Audio Stream Mixer",
        subtitle_zh: "独立调节每个应用的播放音量、静音状态与目标输出声卡",
        subtitle_en: "Control per-application volume, mute state, and target audio sink",
        keywords: "audio mixer per app stream routing 混音 应用音量 音频流",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "capture-center",
        icon_name: "camera-photo-symbolic",
        title_zh: "窗口截图、区域标注与录屏",
        title_en: "Window Screenshots, Annotation & Recording",
        subtitle_zh: "点选窗口或截取当前窗口，框选区域并标注，设置硬件加速录屏",
        subtitle_en: "Choose a window or capture the active one, annotate a region and set up hardware recording",
        keywords: "screenshot capture window pick choose active niridesk-capture annotate record ffmpeg vaapi nvenc av1 hevc h264 mp4 截图 选择窗口 选择窗口截图 点选窗口 当前窗口 窗口截图 区域截图 标注 录屏",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "capture-ocr-swatches",
        icon_name: "color-select-symbolic",
        title_zh: "屏幕识字、扫码与取色",
        title_en: "Screen OCR, Codes & Colors",
        subtitle_zh: "识别文字和条码，可选自动复制，查看最近 24 个取色记录",
        subtitle_en: "Read text and codes, choose automatic copying and browse 24 recent colors",
        keywords: "ocr color picker swatch hex rgb oklch 识字 取色 色板 qr barcode zbar 自动复制 二维码 条形码 扫码",
    },
    // Domain 5: Network & Remote (7 cards)
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-wifi",
        icon_name: "network-wireless-symbolic",
        title_zh: "Wi-Fi、活跃网卡 IP 与 DNS 预设",
        title_en: "Wi-Fi, Active NICs & DNS Presets",
        subtitle_zh: "管理无线网络与网卡，按连接设置本次或保存的 DNS 并撤销",
        subtitle_en: "Manage Wi-Fi and interfaces, review live or saved DNS per connection and undo changes",
        keywords: "wifi wlan network ip dns dhcp gateway undo ipv4 ipv6 1.1.1.1 8.8.8.8 无线 网络 网卡 解析 预设 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-profiles",
        icon_name: "network-wired-symbolic",
        title_zh: "已保存的 NetworkManager 网络配置",
        title_en: "Saved NetworkManager Profiles",
        subtitle_zh: "连接、断开、切换自动连接或安全删除已保存的网络配置文件",
        subtitle_en: "Connect, toggle autoconnect, or delete saved NetworkManager profiles",
        keywords: "net-profiles nmcli saved connection autoconnect 网络配置 自动连接",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-vpn",
        icon_name: "network-vpn-symbolic",
        title_zh: "VPN 与 WireGuard 加密隧道",
        title_en: "VPN & WireGuard Tunnels",
        subtitle_zh: "查看 WireGuard 接口与对端流量，一键启停 WireGuard 或 OpenVPN",
        subtitle_en: "Inspect WireGuard peers and toggle WireGuard or OpenVPN tunnels",
        keywords: "net-vpn vpn wireguard openvpn wg tunnel peer 隧道 虚拟专网",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-proxy",
        icon_name: "network-server-symbolic",
        title_zh: "系统代理与免代理规则配置",
        title_en: "Isolated System Proxy Configuration",
        subtitle_zh: "配置隔离的 HTTP、HTTPS、SOCKS5 代理地址与直连免代理列表",
        subtitle_en: "Configure HTTP, HTTPS, SOCKS5, and NO_PROXY rules in environment.d",
        keywords: "net-proxy proxy http https socks5 no_proxy 代理 系统代理 免代理",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-hosts",
        icon_name: "text-x-generic-symbolic",
        title_zh: "/etc/hosts 自定义本地域名映射",
        title_en: "/etc/hosts Custom Domain Entries",
        subtitle_zh: "可视化增删 /etc/hosts 隔离区块内的本地域名映射并自动备份",
        subtitle_en: "Visually manage isolated custom /etc/hosts entries with Polkit backups",
        keywords: "net-hosts /etc/hosts dns hosts domain localhost 域名映射 自定义映射",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-bluetooth",
        icon_name: "bluetooth-active-symbolic",
        title_zh: "蓝牙设备与电量",
        title_en: "Bluetooth Devices & Battery",
        subtitle_zh: "管理蓝牙电源、配对与连接，查看设备电量，按需检查全局实验接口",
        subtitle_en: "Manage Bluetooth devices and battery reports, or review global experimental interfaces",
        keywords: "bluetooth bluez pair forget connect headset battery experimental interfaces main.conf 蓝牙 配对 外设 电量 蓝牙实验接口 全局实验接口",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-remote",
        icon_name: "network-workgroup-symbolic",
        title_zh: "SSH、Tailscale 与桌面门户",
        title_en: "SSH, Tailscale & Desktop Portal",
        subtitle_zh: "分别管理服务启停与开机自启，查看门户状态和屏幕共享",
        subtitle_en: "Manage running services and startup separately, review portal status and screen sharing",
        keywords: "remote ssh sshd tailscale portal screencast sharing startup undo enable disable 远程 组网 屏幕共享 启停 开机 自启 撤销 门户",
    },
];
