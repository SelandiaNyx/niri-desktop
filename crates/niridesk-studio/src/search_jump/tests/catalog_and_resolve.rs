//! Catalog coverage, single-language copy purity, anchor/preset uniqueness invariants, and
//! keybind indexing tests for `search_jump`.

use std::collections::{HashMap, HashSet};

use niridesk_ipc::{StudioTab, UiLocale};

use super::super::{JumpAction, JumpItem, build_jump_catalog, search_jump_catalog};
use super::make_keybind;

#[test]
fn jump_catalog_scores_wallpapers_display_fit_and_badge_zh() {
    let catalog = build_jump_catalog(&[]);

    let fit_hits = search_jump_catalog(&catalog, "壁纸适配", 8);
    assert!(
        fit_hits.iter().any(|h| matches!(
            h.item.action,
            JumpAction::NavigateCard {
                card_id: "wallpapers-display-fit",
                ..
            }
        )),
        "expected wallpapers-display-fit in ZhCn query results"
    );

    let badge_hits = search_jump_catalog(&catalog, "主题预设", 10);
    assert!(
        !badge_hits.is_empty(),
        "expected badge_zh match for 主题预设"
    );
    assert!(
        badge_hits
            .iter()
            .all(|h| h.item.badge_zh == "主题预设" || h.score > 0),
        "unexpected non-positive score in badge_zh hits"
    );
}

#[test]
fn jump_catalog_covers_wave9_and_10_controls_cleanly() {
    let catalog = build_jump_catalog(&[]);
    for (query, expected_card) in [
        ("播完切换", "wallpapers-playlist"),
        ("清空播放列表", "wallpapers-playlist"),
        ("clear playlist", "wallpapers-playlist"),
        ("wallpaper audio volume", "wallpapers-playlist"),
        ("加入播放列表", "wallpapers-gallery"),
        ("warp mouse focus", "input-devices"),
        ("实时排版", "appearance-presets"),
        ("bluetooth forget", "net-bluetooth"),
        ("bluez experimental", "net-bluetooth"),
        ("蓝牙实验接口", "net-bluetooth"),
        ("notification search ctrl+f", "notif-rules"),
        ("透明大页 内核调优", "kernel-tunables"),
        ("并行下载 终端颜色", "pacman-options"),
        ("pacman.conf ParallelDownloads", "pacman-options"),
        ("系统配置 编辑器", "configs-editor"),
        ("开机自启", "pkg-browser"),
        ("开机耗时 启动分析", "services-boot-profile"),
        ("系统快照", "storage-snapper"),
        ("硬盘健康 smart fstab", "storage-smart-fstab"),
        ("smart health fstab", "storage-smart-fstab"),
        ("定时任务 定时器", "services-timers"),
        ("systemd timers schedule", "services-timers"),
        ("主机名 网络校时", "appearance-timezone"),
        ("DNS 预设", "net-wifi"),
        ("进程 优先级 暂停", "perf-processes"),
        ("自定义快捷键", "keybinds-table"),
        ("系统总览", "home-overview"),
        ("一键场景模式", "home-modes"),
        ("场景模式", "home-modes"),
        ("桌面场景", "home-modes"),
        ("desktop modes", "home-modes"),
        ("quick scene modes", "home-modes"),
        ("一键修复", "home-autofix"),
        ("快捷开关", "home-quick"),
        ("整机状态", "home-overview"),
        ("overview", "home-overview"),
        ("one click fix", "home-autofix"),
        // Wave B cards
        ("登录终端 登录壁纸", "appearance-user-account"),
        ("greeter wallpaper", "appearance-user-account"),
        ("内核调度 睿频", "perf-scx-silicon"),
        ("sched_ext eevdf", "perf-scx-silicon"),
        ("scx_loader scx_cosmos", "perf-scx-silicon"),
        ("调度预设 撤销", "perf-scx-silicon"),
        ("温度 风扇 传感器", "perf-hwmon-matrix"),
        ("hwmon rpm", "perf-hwmon-matrix"),
        ("USB防断连 电池充电上限", "perf-usb-power"),
        ("usb autosuspend logind", "perf-usb-power"),
        ("usb runtime autosuspend", "perf-usb-power"),
        ("当前连接 自动休眠", "perf-usb-power"),
        ("充电起点 限充", "perf-usb-power"),
        ("battery charge ceiling", "perf-usb-power"),
        ("logind power key", "perf-usb-power"),
        ("docked lid switch", "perf-usb-power"),
        ("合盖 外接电源 扩展坞", "perf-usb-power"),
        ("无线外设 电量", "perf-wireless-battery"),
        ("wireless battery bluez", "perf-wireless-battery"),
        ("内存压缩 防卡死", "storage-zram-maint"),
        ("zram zstd systemd-oomd", "storage-zram-maint"),
        ("引导 启动项", "boot-kernels"),
        ("grub systemd-boot", "boot-kernels"),
        ("软件商店 精选软件", "pkg-app-store"),
        ("curated apps", "pkg-app-store"),
        ("仓库搜索 系统更新", "pkg-repo-search"),
        ("aur search", "pkg-repo-search"),
        ("监听端口 防火墙规则", "pkg-ports-rules"),
        ("listening ports tcp udp", "pkg-ports-rules"),
        // Domain 1 4-subtab & font/icon/cursor cards
        ("侧栏 停靠 模糊 动效", "appearance-shell-layout"),
        ("rail dock language blur motion", "appearance-shell-layout"),
        ("系统字体 图标 指针", "appearance-fonts-themes"),
        (
            "fontconfig nerd font icon cursor size",
            "appearance-fonts-themes",
        ),
        // Domain 5 sub-tabs & new VPN/Proxy/Hosts/Profiles cards
        ("已保存的网络配置 自动连接", "net-profiles"),
        ("saved profiles autoconnect", "net-profiles"),
        ("WireGuard 隧道", "net-vpn"),
        ("wireguard openvpn tunnel", "net-vpn"),
        ("系统代理 SOCKS5", "net-proxy"),
        ("http_proxy socks5 no_proxy", "net-proxy"),
        ("hosts 自定义映射", "net-hosts"),
        ("/etc/hosts custom entries", "net-hosts"),
        // Wave 1 Track B Domain 4 modular cards
        ("蓝牙 编码器 ldac", "audio-card-profiles"),
        ("bluetooth codec sbc-xq", "audio-card-profiles"),
        ("降噪 回声消除", "audio-echo-cancel"),
        ("echo cancel webrtc", "audio-echo-cancel"),
        ("ocr 取色", "capture-ocr-swatches"),
        ("二维码 扫码", "capture-ocr-swatches"),
        ("qr barcode", "capture-ocr-swatches"),
        // Wave 1 Track D: Domain 10 Kernel Modules, Pacnew & Backup Archive
        ("内核模块 黑名单", "kernel-modules"),
        ("modprobe blacklist", "kernel-modules"),
        ("pacnew pacsave", "pacnew-resolver"),
        ("历史备份 归档", "config-backups-history"),
        ("backup history archive", "config-backups-history"),
        // Wave 1 Track C: Domain 3 Input Hardware, Fcitx5 & Extended Default Apps
        ("已连接输入硬件设备 手柄 数位板", "input-hardware-inspector"),
        ("fcitx5 输入法 重启", "input-fcitx5"),
        ("pdf 压缩包 默认应用", "default-apps-media"),
        // Wave 2 Track G: Domain 9 Notification History, Conflict-Aware Keybinds & Visual Window Rules
        ("通知历史 测试通知", "notif-history"),
        ("notification history test", "notif-history"),
        ("应用窗口规则 防录屏 透明度", "niri-window-rules"),
        ("window rules screencast privacy", "niri-window-rules"),
        // Wave 2 Track H: Domain 2 Per-Output & Smart Policies
        ("多屏壁纸分配", "wallpapers-output-assign"),
        ("multi display assignment", "wallpapers-output-assign"),
        ("智能遮挡暂停", "wallpapers-smart-policies"),
        // Wave 5 Track 1: Flatpak Sandbox & Live Docker/Podman + Waydroid Launcher
        ("flatpak 沙盒权限", "pkg-flatpak-sandbox"),
        ("docker podman 日志", "pkg-live-containers"),
        ("waydroid android 应用", "pkg-live-containers"),
        // Wave 5 Track 3: Mirrorlist Benchmarker, Session Env Vars & Portable Bundle
        ("镜像测速 mirrorlist rtt", "pkg-mirrorlist"),
        ("mirrorlist speed benchmark", "pkg-mirrorlist"),
        ("会话环境变量 environment.d", "configs-user-env"),
        ("session environment proton wayland", "configs-user-env"),
        ("便携迁移包 导出 tar.gz", "configs-portable-bundle"),
        ("portable migration bundle", "configs-portable-bundle"),
        // Wave 5 Track 2: Device Tree & Per-App Launch Profiles
        ("pcie iommu 设备树 诊断报告", "perf-device-tree"),
        ("iommu usb mbps diagnostic", "perf-device-tree"),
        ("应用启动配方 环境变量", "perf-app-profiles"),
        ("gamemode mangohud force wayland", "perf-app-profiles"),
        // Wave 6 Track C: Resource Monitor Pro
        ("网络吞吐 磁盘读写 iops", "perf-net-disk-io"),
        ("network disk io iops", "perf-net-disk-io"),
        // All-in-One Studio Beginner Onboarding, Terminal, IME & Deprecated Migration
        ("新手就绪 引导清单", "home-onboarding"),
        ("beginner readiness checklist", "home-onboarding"),
        ("终端配置 alacritty kitty", "appearance-terminal"),
        ("terminal emulator starship", "appearance-terminal"),
        ("aur 助手 paru-bin yay-bin", "pkg-aur-onboarding"),
        ("aur helper onboarding", "pkg-aur-onboarding"),
        ("过期包 弃用 迁移", "pkg-deprecated-migration"),
        ("deprecated orphan migrate", "pkg-deprecated-migration"),
        ("拼音 云拼音 候选框", "input-fcitx5"),
        ("中国大陆 镜像预设", "pkg-mirrorlist"),
        ("通行密钥 passkey ssh", "pkg-passkey-vault"),
        ("passkey fido2 ssh vault", "pkg-passkey-vault"),
        // Wave E: All-in-One OS convergence cards
        ("快照差异 coredump", "storage-snapper-coredump"),
        ("snapper diff coredumpctl", "storage-snapper-coredump"),
        ("多用户 指纹 fprintd", "appearance-users-bio-locale"),
        ("fprintd pam locale vconsole", "appearance-users-bio-locale"),
        ("固件 fwupd lvfs", "pkg-firmware-trust"),
        ("fwupd thunderbolt trust", "pkg-firmware-trust"),
        ("隐私护盾 摄像头 uvcvideo", "audio-privacy-shield"),
        ("camera privacy shield uvcvideo", "audio-privacy-shield"),
        ("应用门户权限", "audio-privacy-shield"),
        ("portal permissions", "audio-privacy-shield"),
        ("单应用隐私", "pkg-browser"),
        ("app privacy", "pkg-browser"),
        ("打印机 cups ipp", "net-cups-printers"),
        ("cups ipp printer queue", "net-cups-printers"),
        ("取消 作业", "net-cups-printers"),
        ("cancel job", "net-cups-printers"),
        ("唤醒源 acpi usb", "perf-wakeup-sources"),
        ("acpi usb wakeup sources", "perf-wakeup-sources"),
        ("usb runtime wakeup", "perf-wakeup-sources"),
        ("只读 acpi 唤醒权限", "perf-wakeup-sources"),
        ("无障碍 高对比度", "appearance-accessibility"),
        ("accessibility high contrast", "appearance-accessibility"),
        ("侧栏显示位置", "appearance-rail-placement"),
        ("rail placement", "appearance-rail-placement"),
        ("侧栏模块 农历", "appearance-rail-modules"),
        ("rail modules capsules", "appearance-rail-modules"),
        ("功耗 续航 节能", "perf-power-endurance"),
        ("battery endurance power tune", "perf-power-endurance"),
    ] {
        let hits = search_jump_catalog(&catalog, query, 5);
        assert!(
            hits.iter().any(|h| matches!(
                h.item.action,
                JumpAction::NavigateCard { card_id, .. } if card_id == expected_card
            )),
            "expected '{expected_card}' for query '{query}'"
        );
    }
}

#[test]
fn jump_catalog_registers_home_modes_in_home_tab() {
    let catalog = build_jump_catalog(&[]);
    let entry = catalog
        .iter()
        .find(|item| {
            matches!(
                item.action,
                JumpAction::NavigateCard {
                    tab: StudioTab::Home,
                    card_id: "home-modes"
                }
            )
        })
        .expect("expected home-modes registered under StudioTab::Home");
    assert_eq!(entry.tab, StudioTab::Home);
    assert_eq!(entry.title(UiLocale::ZhCn), "桌面场景");
    assert_eq!(entry.title(UiLocale::EnUs), "Quick Scene Modes");
}

#[test]
fn jump_catalog_all_entries_pass_strict_single_language_copy() {
    let catalog = build_jump_catalog(&[]);
    for item in &catalog {
        for loc in UiLocale::ALL {
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, item.title(loc)),
                Ok(()),
                "title violation ({loc}): {:?}",
                item.title(loc)
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, item.subtitle(loc)),
                Ok(()),
                "subtitle violation ({loc}): {:?}",
                item.subtitle(loc)
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, item.badge(loc)),
                Ok(()),
                "badge violation ({loc}): {:?}",
                item.badge(loc)
            );
        }
    }
}

#[test]
fn jump_catalog_card_id_anchor_and_preset_uniqueness_invariants() {
    let catalog = build_jump_catalog(&[]);
    let mut seen_zh = HashSet::new();
    let mut seen_en = HashSet::new();
    let mut counts_by_anchor: HashMap<(&str, &str), usize> = HashMap::new();
    let mut seen_presets = HashSet::new();

    for item in &catalog {
        match &item.action {
            JumpAction::NavigateCard { tab, card_id } => {
                assert_eq!(*tab, item.tab);
                let slug = tab.as_slug();
                assert!(StudioTab::ALL.contains(tab));
                assert_eq!(StudioTab::from_slug(slug), Some(*tab));
                assert!(!card_id.is_empty());
                assert!(!card_id.starts_with('-'));
                assert!(!card_id.ends_with('-'));
                assert!(!card_id.contains("--"));
                assert!(
                    card_id
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                    "invalid card_id format: {card_id}"
                );
                assert!(
                    seen_zh.insert((*tab, *card_id, item.title_zh.as_str())),
                    "duplicate (tab, card_id, title_zh): {tab:?} / {card_id} / {}",
                    item.title_zh
                );
                assert!(
                    seen_en.insert((*tab, *card_id, item.title_en.as_str())),
                    "duplicate (tab, card_id, title_en): {tab:?} / {card_id} / {}",
                    item.title_en
                );
                *counts_by_anchor.entry((slug, *card_id)).or_default() += 1;
            }
            JumpAction::ApplyThemePreset { preset_id } => {
                assert_eq!(item.tab, StudioTab::Appearance);
                assert!(!preset_id.is_empty());
                assert!(
                    seen_presets.insert(*preset_id),
                    "duplicate preset_id: {preset_id}"
                );
            }
            JumpAction::InspectKeybind { .. } => {
                panic!("unexpected InspectKeybind entry when building catalog with empty keybinds");
            }
        }
    }

    assert_eq!(seen_presets.len(), niridesk_design::all_presets().len());
    for ((slug, card_id), count) in counts_by_anchor {
        let expected = match (slug, card_id) {
            ("home", "home-overview") | ("packages-security", "pkg-browser") => 2,
            _ => 1,
        };
        assert_eq!(
            count, expected,
            "unexpected occurrence count for anchor ({slug}, {card_id})"
        );
    }
}

#[test]
fn jump_catalog_keybind_entries_are_indexed_with_inspect_action_and_purity() {
    let base = build_jump_catalog(&[]);
    let keybinds = vec![
        make_keybind("Mod+Q", "windows", "close-window", None),
        make_keybind("Mod+F", "windows", "fullscreen-window", None),
        make_keybind(
            "XF86AudioMute",
            "media-system",
            "spawn wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle",
            None,
        ),
    ];
    let with_kb = build_jump_catalog(&keybinds);
    assert_eq!(with_kb.len(), base.len() + keybinds.len());

    let kb_items: Vec<&JumpItem> = with_kb
        .iter()
        .filter(|item| matches!(item.action, JumpAction::InspectKeybind { .. }))
        .collect();
    assert_eq!(kb_items.len(), keybinds.len());
    for detail in ["wpctl", "DEFAULT_AUDIO_SINK", "set-mute"] {
        assert!(kb_items.iter().all(|item| !item.keywords.contains(detail)));
        assert!(kb_items.iter().all(|item| !item.title(UiLocale::EnUs).contains(detail)));
    }

    for (item, kb) in kb_items.iter().zip(keybinds.iter()) {
        assert_eq!(item.tab, StudioTab::NotificationsKeybinds);
        assert_eq!(
            item.action,
            JumpAction::InspectKeybind {
                chord: kb.chord.clone()
            }
        );
        for loc in UiLocale::ALL {
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, item.title(loc)),
                Ok(()),
                "keybind title violation ({loc}): {:?}",
                item.title(loc)
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, item.subtitle(loc)),
                Ok(()),
                "keybind subtitle violation ({loc}): {:?}",
                item.subtitle(loc)
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, item.badge(loc)),
                Ok(()),
                "keybind badge violation ({loc}): {:?}",
                item.badge(loc)
            );
        }
    }

    let chord_hits = search_jump_catalog(&with_kb, "Mod+Q", 10);
    assert!(chord_hits.iter().any(|h| matches!(
        &h.item.action,
        JumpAction::InspectKeybind { chord } if chord == "Mod+Q"
    )));
    let action_hits = search_jump_catalog(&with_kb, "close-window", 10);
    assert!(action_hits.iter().any(|h| matches!(
        &h.item.action,
        JumpAction::InspectKeybind { chord } if chord == "Mod+Q"
    )));
}
