//! Unit tests for `config_editor::save_undo` mutation target classification.

use std::path::PathBuf;

use niridesk_sys::{ConfigCatalogEntry, ConfigCategory, ConfigSyntaxKind};

use super::ConfigMutationTargets;

fn entry(id: &str, category: ConfigCategory) -> ConfigCatalogEntry {
    ConfigCatalogEntry {
        id: id.to_string(),
        category,
        syntax: ConfigSyntaxKind::PlainText,
        path: PathBuf::from("/tmp/mock.conf"),
        read_only: false,
        requires_polkit: false,
        exists: true,
        title_zh: "mock".to_string(),
        title_en: "mock".to_string(),
        description_zh: "mock".to_string(),
        description_en: "mock".to_string(),
    }
}

#[test]
fn config_mutation_targets_classify_niri_fcitx_shell_and_tunables() {
    let niri = ConfigMutationTargets::from_entry(&entry(
        "niri.desktop_settings",
        ConfigCategory::NiriModules,
    ));
    assert!(niri.is_niri && !niri.is_fcitx && !niri.is_shell_state && !niri.needs_tunable_sync);

    let fcitx =
        ConfigMutationTargets::from_entry(&entry("app.fcitx5_profile", ConfigCategory::DesktopApps));
    assert!(!fcitx.is_niri && fcitx.is_fcitx && !fcitx.is_shell_state && !fcitx.needs_tunable_sync);

    let shell = ConfigMutationTargets::from_entry(&entry(
        "state.appearance",
        ConfigCategory::DesktopApps,
    ));
    assert!(!shell.is_niri && !shell.is_fcitx && shell.is_shell_state && !shell.needs_tunable_sync);

    let sysctl = ConfigMutationTargets::from_entry(&entry(
        "etc.sysctl_studio",
        ConfigCategory::ReadOnlySystemEtc,
    ));
    assert!(
        !sysctl.is_niri
            && !sysctl.is_fcitx
            && !sysctl.is_shell_state
            && sysctl.needs_tunable_sync
    );
}
