//! Unit tests for pure copy formatters and VM preset specs in `tunables_card::actions_wire`.

use niridesk_ipc::UiLocale;

use super::messages::{
    PolkitMutationKind, VM_PRESET_BALANCED, VM_PRESET_GAMING, format_pacman_confirm_body,
    format_polkit_outcome, format_polkit_progress, format_probe_error,
    format_vm_preset_confirm_body, probe_ok_status,
};
use crate::domains::configs_audit::PolkitOpError;

#[test]
fn probe_copy_formats_both_locales() {
    assert!(probe_ok_status(UiLocale::ZhCn).contains("Pacman"));
    assert!(probe_ok_status(UiLocale::EnUs).contains("/etc/pacman.conf"));
    assert_eq!(
        format_probe_error("io boom", UiLocale::ZhCn),
        "读取当前内核调优参数失败：io boom"
    );
    assert_eq!(
        format_probe_error("io boom", UiLocale::EnUs),
        "Failed probing kernel tunables: io boom"
    );
}

#[test]
fn vm_preset_specs_and_confirm_bodies_match_contract() {
    assert_eq!(VM_PRESET_BALANCED.swappiness, 60);
    assert_eq!(VM_PRESET_BALANCED.max_map_count, 262_144);
    assert_eq!(VM_PRESET_BALANCED.vfs_cache_pressure, 100);
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_BALANCED, UiLocale::ZhCn),
        "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=262144，vm.vfs_cache_pressure=100）并立即加载生效。是否继续？"
    );
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_BALANCED, UiLocale::EnUs),
        "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=262144, vm.vfs_cache_pressure=100) and apply live via Polkit?"
    );

    assert_eq!(VM_PRESET_GAMING.swappiness, 60);
    assert_eq!(VM_PRESET_GAMING.max_map_count, 1_048_576);
    assert_eq!(VM_PRESET_GAMING.vfs_cache_pressure, 50);
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_GAMING, UiLocale::ZhCn),
        "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=1048576，vm.vfs_cache_pressure=50）并立即加载生效。是否继续？"
    );
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_GAMING, UiLocale::EnUs),
        "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=1048576, vm.vfs_cache_pressure=50) and apply live via Polkit?"
    );
}

#[test]
fn pacman_confirm_body_formats_color_and_count_per_locale() {
    assert_eq!(
        format_pacman_confirm_body(8, true, UiLocale::ZhCn),
        "将修改 /etc/pacman.conf（并行下载设为 8，彩色输出设为开启），原有文件会自动备份并保留全部软件源与注释。是否继续？"
    );
    assert_eq!(
        format_pacman_confirm_body(5, false, UiLocale::ZhCn),
        "将修改 /etc/pacman.conf（并行下载设为 5，彩色输出设为关闭），原有文件会自动备份并保留全部软件源与注释。是否继续？"
    );
    assert_eq!(
        format_pacman_confirm_body(10, true, UiLocale::EnUs),
        "Update /etc/pacman.conf (ParallelDownloads=10, Color=on) via Polkit? A local backup is saved first and all repositories/comments are preserved."
    );
    assert_eq!(
        format_pacman_confirm_body(1, false, UiLocale::EnUs),
        "Update /etc/pacman.conf (ParallelDownloads=1, Color=off) via Polkit? A local backup is saved first and all repositories/comments are preserved."
    );
}

#[test]
fn polkit_progress_and_outcome_flags_cover_all_kinds() {
    for kind in [
        PolkitMutationKind::Thp,
        PolkitMutationKind::VmPreset,
        PolkitMutationKind::Pacman,
    ] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            assert!(!format_polkit_progress(kind, loc).is_empty());

            let (ok_msg, ok_err) = format_polkit_outcome(kind, &Ok(()), loc);
            assert!(!ok_err);
            assert!(!ok_msg.is_empty());

            let (deny_msg, deny_err) = format_polkit_outcome(
                kind,
                &Err(PolkitOpError::CancelledOrDenied("dismissed".to_string())),
                loc,
            );
            assert!(!deny_err);
            assert!(deny_msg.contains("dismissed"));

            let (fail_msg, fail_err) = format_polkit_outcome(
                kind,
                &Err(PolkitOpError::Failed("exit 1".to_string())),
                loc,
            );
            assert!(fail_err);
            assert!(fail_msg.contains("exit 1"));
        }
    }
}
