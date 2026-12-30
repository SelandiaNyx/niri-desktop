//! Search contracts for complete bilingual requests, exact destinations,
//! and the public card catalog. No host metadata, probes or GTK required.

use crate::search_jump::{
    InstalledSection, JumpAction, JumpItem, build_jump_catalog, installed_section,
    search_jump_catalog,
};
use niridesk_ipc::UiLocale;

fn first(catalog: &[JumpItem], query: &str) -> JumpItem {
    search_jump_catalog(catalog, query, 1)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no destination for {query}"))
        .item
}

fn card(item: &JumpItem) -> &'static str {
    let JumpAction::NavigateCard { card_id, .. } = item.action else {
        panic!("expected safe navigation, got {:?}", item.action);
    };
    card_id
}

#[test]
fn complete_phrases_beat_domain_badges_fuzzy_letters_and_subtitles() {
    let catalog = build_jump_catalog(&[]);
    for (target, queries) in [
        (
            "pkg-browser",
            &[
                "应用",
                "软件管理",
                "已安装的软件",
                "卸载应用",
                "APP",
                "applications",
                "manage apps",
                "installed software",
                "remove app",
            ][..],
        ),
        (
            "services-systemd",
            &[
                "services",
                "background services",
                "start service",
                "重启服务",
                "管理服务",
                "用户服务",
                "停止服务",
                "服务列表",
                "example@demo.service",
            ],
        ),
        (
            "perf-processes",
            &[
                "process",
                "processes",
                " running  processes  ",
                "pid",
                "PID 3412",
                "3412",
                "进程列表",
                "结束任务",
                "终止进程",
                "后台进程",
                "正在运行",
            ],
        ),
        (
            "configs-editor",
            &[
                "配置",
                "原始配置",
                "编辑配置文件",
                "系统设置",
                "configuration",
                "configuration file",
                "config",
                "settings editor",
                "niri/config.kdl",
                "alacritty.toml",
            ],
        ),
        ("services-journal", &["服务日志", "service logs"]),
        ("appearance-presets", &["主题设置", "theme settings"]),
        ("net-wifi", &["wifi", "无线网络"]),
        ("keybinds-table", &["快捷键", "keyboard shortcuts"]),
    ] {
        for &q in queries {
            assert_eq!(card(&first(&catalog, q)), target, "{q}");
        }
    }
}

#[test]
fn selected_browser_result_determines_the_inner_section() {
    let catalog = build_jump_catalog(&[]);
    for (section, queries) in [
        (
            InstalledSection::Apps,
            ["应用管理", "应用程序", "apps", "manage applications"],
        ),
        (
            InstalledSection::Login,
            ["开机启动", "登录自启", "login items", "startup apps"],
        ),
        (
            InstalledSection::Packages,
            ["软件包", "全部软件包", "packages", "Installed Packages"],
        ),
    ] {
        for q in queries {
            assert_eq!(
                installed_section(&first(&catalog, q), q),
                Some(section),
                "{q}"
            );
        }
    }
    let rows = catalog
        .iter()
        .filter(|r| installed_section(r, "login").is_some())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        installed_section(rows[0], "login items"),
        Some(InstalledSection::Apps)
    );
    assert_eq!(
        installed_section(rows[1], "apps"),
        Some(InstalledSection::Login)
    );
}

#[test]
fn preserve_every_named_card_and_scope_specific_requests() {
    let catalog = build_jump_catalog(&[]);
    for row in &catalog {
        if let JumpAction::NavigateCard { card_id, .. } = row.action {
            for q in [
                row.title(UiLocale::ZhCn),
                row.title(UiLocale::EnUs),
                card_id,
            ] {
                assert_eq!(card(&first(&catalog, q)), card_id, "{q}");
            }
        }
    }
    for (q, target) in [
        ("default apps", "default-apps"),
        ("应用权限", "pkg-flatpak-sandbox"),
        ("app permissions", "pkg-flatpak-sandbox"),
        ("软件商店", "pkg-app-store"),
        ("开机耗时", "services-boot-profile"),
    ] {
        assert_eq!(card(&first(&catalog, q)), target, "{q}");
    }
    for q in ["app", "apps", "应用", "apply", "ap", "pre"] {
        assert!(
            !search_jump_catalog(&catalog, q, 14)
                .iter()
                .any(|hit| matches!(hit.item.action, JumpAction::ApplyThemePreset { .. })),
            "{q}"
        );
    }
    for row in &catalog {
        if let JumpAction::ApplyThemePreset { preset_id } = row.action {
            assert_eq!(first(&catalog, preset_id).action, row.action);
        }
    }
}
