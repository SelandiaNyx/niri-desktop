//! Focused pure-Rust unit tests for `packages_security::firewall_ports::security_card`.
//!
//! All tests are deterministic with zero GTK display, zero `env::set_var`, and zero hardcoded
//! host paths (temporary directories are isolated per test and removed on `Drop`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{UiLocale as DesignLocale, tr, validate_single_language_copy};
use niridesk_ipc::{
    DaemonResponse, UiLocale, bind_unix_listener, spawn_ipc_server_with_shutdown,
};
use niridesk_sys::{HostFirewallBackend, KeyringAuditReport, KeyringPamStatus, KeyringUnlockState};

use super::state_and_rows::{
    firewall_row_desc_and_badge, probe_polkit_agent_online, probe_screencast_rules_present,
};
use crate::domains::packages_security::firewall_ports::helpers::format_keyring_security_summary;

type FirewallRowExpectation = (bool, Option<HostFirewallBackend>, bool, bool);
type TempPath = PathBuf;

const ALL_FIREWALL_BACKENDS: [Option<HostFirewallBackend>; 3] = [
    None,
    Some(HostFirewallBackend::Ufw),
    Some(HostFirewallBackend::Firewalld),
];
const ALL_KEYRING_STATES: [KeyringUnlockState; 6] = [
    KeyringUnlockState::Unlocked,
    KeyringUnlockState::Locked,
    KeyringUnlockState::LoginCollectionMissing,
    KeyringUnlockState::ServiceInactive,
    KeyringUnlockState::NotInstalled,
    KeyringUnlockState::Indeterminate,
];

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard(TempPath);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk_sec_card_{tag}_{}_{}_{}",
            std::process::id(),
            stamp,
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create isolated temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn probe_screencast_rules_present_checks_kdl_content_and_niri_presence() {
    let tmp = TempDirGuard::new("markers");
    let base = tmp.path();
    fs::create_dir_all(base.join("conf")).expect("create conf dir");
    fs::create_dir_all(base.join("theme")).expect("create theme dir");
    let root_cfg = base.join("config.kdl");
    let layer_rules = base.join("conf/layer-rules.kdl");
    let theme_kdl = base.join("theme/theme.kdl");

    // Missing marker files -> false even when Niri is present.
    assert!(!probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Empty marker files must NOT report Protected.
    fs::write(&layer_rules, "").expect("write empty layer-rules");
    fs::write(&theme_kdl, "   \n\t\n").expect("write whitespace theme");
    assert!(!probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Non-matching KDL content must NOT report Protected.
    fs::write(&layer_rules, "layer-rule {\n    place-within-backdrop true\n}\n")
        .expect("write non-matching layer-rules");
    assert!(!probe_screencast_rules_present(&root_cfg, true));

    // Line-commented-only `// block-out-from` must NOT report Protected.
    fs::write(&layer_rules, "// block-out-from \"screencast\"\n").expect("write line comment");
    assert!(!probe_screencast_rules_present(&root_cfg, true));

    // Block-commented and nested block-commented occurrences must NOT report Protected.
    fs::write(
        &layer_rules,
        "/* outer /* inner */ block-out-from \"screencast\" */\n/* unclosed block-out-from",
    )
    .expect("write block comment");
    assert!(!probe_screencast_rules_present(&root_cfg, true));

    // Quoted string literal or prefixed/suffixed identifier must NOT report Protected.
    fs::write(
        &layer_rules,
        "layer-rule {\n    match namespace=\"block-out-from\"\n    my-block-out-from true\n    block-out-from-disabled true\n}\n",
    )
    .expect("write quoted/partial tokens");
    assert!(!probe_screencast_rules_present(&root_cfg, true));

    // Valid non-comment `block-out-from` in layer-rules.kdl -> true only when Niri is present.
    fs::write(
        &layer_rules,
        "layer-rule {\n    match namespace=\"foo//bar\"\n    block-out-from \"screencast\"\n}\n",
    )
    .expect("write valid layer-rules");
    assert!(probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Commented layer-rules.kdl + valid theme/theme.kdl -> true only when Niri is present.
    fs::write(&layer_rules, "// block-out-from \"screencast\"\n").expect("comment layer-rules");
    fs::write(&theme_kdl, "layer-rule { block-out-from/*c*/\"screencast\" }\n")
        .expect("write valid theme");
    assert!(probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Remove layer-rules.kdl, keeping valid theme/theme.kdl -> still true when Niri is present.
    fs::remove_file(&layer_rules).expect("rm layer-rules");
    assert!(probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));
}

#[test]
fn probe_screencast_rules_present_rejects_dirs_oversized_invalid_utf8_and_handles_special_chars() {
    assert!(!probe_screencast_rules_present(Path::new(""), true));
    assert!(!probe_screencast_rules_present(Path::new(""), false));
    assert!(!probe_screencast_rules_present(Path::new("/"), true));

    let tmp = TempDirGuard::new("dirs_special");
    let base = tmp.path().join("dir's & spaces");
    fs::create_dir_all(base.join("conf/layer-rules.kdl")).expect("create dir named layer-rules");
    fs::create_dir_all(base.join("theme/theme.kdl")).expect("create dir named theme");
    let root_cfg = base.join("config.kdl");

    // Directories with marker names must not pass.
    assert!(!probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Valid regular file satisfies the probe even with special chars in path.
    fs::remove_dir(base.join("conf/layer-rules.kdl")).expect("rm marker dir");
    let layer_rules = base.join("conf/layer-rules.kdl");
    fs::write(&layer_rules, "layer-rule {\n    block-out-from \"screencast\"\n}\n")
        .expect("write valid marker file");
    assert!(probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Oversized file (> 512 KiB) must be ignored cleanly even if it contains `block-out-from`.
    let mut oversized = "block-out-from \"screencast\"\n".to_string();
    oversized.push_str(&" ".repeat(512 * 1024));
    fs::write(&layer_rules, oversized).expect("write oversized file");
    assert!(!probe_screencast_rules_present(&root_cfg, true));

    // Invalid UTF-8 bytes must be ignored cleanly without panicking.
    fs::write(&layer_rules, b"block-out-from \"screencast\"\xff\xfe").expect("write invalid utf8");
    assert!(!probe_screencast_rules_present(&root_cfg, true));
}

#[cfg(unix)]
#[test]
fn probe_screencast_rules_present_rejects_symlinks_and_unreadable_files() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = TempDirGuard::new("symlinks");
    let base = tmp.path();
    fs::create_dir_all(base.join("conf")).expect("create conf dir");
    fs::create_dir_all(base.join("theme")).expect("create theme dir");
    let root_cfg = base.join("config.kdl");
    let layer_rules = base.join("conf/layer-rules.kdl");
    let theme_kdl = base.join("theme/theme.kdl");

    // Broken symlink is rejected.
    symlink(base.join("does-not-exist.kdl"), &layer_rules).expect("create broken symlink");
    assert!(!probe_screencast_rules_present(&root_cfg, true));

    // Live symlink pointing to a file with valid `block-out-from` must still be rejected (O_NOFOLLOW).
    let real_target = base.join("target.kdl");
    fs::write(&real_target, "layer-rule {\n    block-out-from \"screencast\"\n}\n")
        .expect("write target");
    fs::remove_file(&layer_rules).expect("rm broken symlink");
    symlink(&real_target, &layer_rules).expect("create live symlink");
    assert!(!probe_screencast_rules_present(&root_cfg, true));

    // Fault isolation: a symlinked layer-rules.kdl does not prevent a valid regular theme.kdl.
    fs::write(&theme_kdl, "layer-rule {\n    block-out-from \"screencast\"\n}\n")
        .expect("write valid theme");
    assert!(probe_screencast_rules_present(&root_cfg, true));
    fs::remove_file(&theme_kdl).expect("rm valid theme");
    fs::remove_file(&layer_rules).expect("rm live symlink");

    // Unreadable file must be ignored cleanly (skip assertion if running with root privileges).
    fs::write(&layer_rules, "layer-rule {\n    block-out-from \"screencast\"\n}\n")
        .expect("write regular layer-rules");
    fs::set_permissions(&layer_rules, fs::Permissions::from_mode(0o000))
        .expect("chmod 000 layer-rules");
    if fs::read(&layer_rules).is_err() {
        assert!(!probe_screencast_rules_present(&root_cfg, true));
    }
    // Restore permissions so TempDirGuard cleans up cleanly.
    fs::set_permissions(&layer_rules, fs::Permissions::from_mode(0o600))
        .expect("restore perms");
}

#[test]
fn probe_polkit_agent_online_tracks_daemon_ping_response() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build test tokio runtime");

    let tmp = TempDirGuard::new("polkit_ipc");
    let missing_sock = tmp.path().join("missing.sock");
    assert!(!rt.block_on(probe_polkit_agent_online(&missing_sock)));

    // Live isolated IPC server responding with Pong -> true; after shutdown -> false.
    let pong_sock = tmp.path().join("pong.sock");
    let (ok_online, ok_after_stop) = rt.block_on(async {
        let listener = bind_unix_listener(&pong_sock).await.expect("bind pong listener");
        let (tx, _rx) = tokio::sync::broadcast::channel(4);
        let handle = spawn_ipc_server_with_shutdown(listener, Some(&pong_sock), tx, |_req| async {
            DaemonResponse::Pong { pid: 4242, protocol_version: 1, timestamp_ns: 0 }
        });
        let online = probe_polkit_agent_online(&pong_sock).await;
        handle.shutdown().await;
        let offline = probe_polkit_agent_online(&pong_sock).await;
        (online, offline)
    });
    assert!(ok_online);
    assert!(!ok_after_stop);

    // Non-Pong response must NOT report Polkit agent online.
    let ack_sock = tmp.path().join("ack.sock");
    let ack_online = rt.block_on(async {
        let listener = bind_unix_listener(&ack_sock).await.expect("bind ack listener");
        let (tx, _rx) = tokio::sync::broadcast::channel(4);
        let handle = spawn_ipc_server_with_shutdown(listener, Some(&ack_sock), tx, |_req| async {
            DaemonResponse::Ack { message: "not pong".to_string() }
        });
        let online = probe_polkit_agent_online(&ack_sock).await;
        handle.shutdown().await;
        online
    });
    assert!(!ack_online);
}

#[test]
fn firewall_row_desc_and_badge_exhaustive_24_case_matrix() {
    const { assert!(ALL_FIREWALL_BACKENDS.len() == 3) };
    const { assert!(ALL_KEYRING_STATES.len() == 6) };

    let sample_cases: [FirewallRowExpectation; 4] = [
        (true, Some(HostFirewallBackend::Ufw), true, true),
        (false, None, false, false),
        (false, Some(HostFirewallBackend::Firewalld), true, false),
        (false, None, true, false),
    ];
    for (fw_ok, backend, loaded, expected_ok) in sample_cases {
        assert_eq!(
            firewall_row_desc_and_badge(fw_ok, backend, loaded, UiLocale::ZhCn).2,
            expected_ok
        );
    }

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let expected_active = firewall_row_desc_and_badge(true, None, false, loc).0;
        let expected_loading = firewall_row_desc_and_badge(false, None, false, loc).0;
        let expected_inactive =
            firewall_row_desc_and_badge(false, Some(HostFirewallBackend::Ufw), true, loc).0;
        let expected_missing = firewall_row_desc_and_badge(false, None, true, loc).0;

        // All 4 states must have pairwise distinct descriptions in both locales.
        let distinct = [expected_active, expected_loading, expected_inactive, expected_missing];
        for i in 0..distinct.len() {
            for j in (i + 1)..distinct.len() {
                assert_ne!(distinct[i], distinct[j], "duplicate desc for {loc:?}: {i} vs {j}");
            }
        }

        // Exhaustively verify all 2 × 3 × 2 = 12 input triples per locale.
        for fw_ok in [false, true] {
            for backend in ALL_FIREWALL_BACKENDS {
                for loaded in [false, true] {
                    let (desc, badge, ok) = firewall_row_desc_and_badge(fw_ok, backend, loaded, loc);
                    assert_eq!(ok, fw_ok);
                    let expected_badge = if fw_ok {
                        tr(loc, "已保护", "Protected")
                    } else {
                        tr(loc, "建议开启", "Recommended")
                    };
                    assert_eq!(badge, expected_badge);

                    let expected_desc = if fw_ok {
                        expected_active
                    } else if !loaded {
                        expected_loading
                    } else if backend.is_some() {
                        expected_inactive
                    } else {
                        expected_missing
                    };
                    assert_eq!(
                        desc, expected_desc,
                        "unexpected desc for ({fw_ok}, {backend:?}, {loaded}, {loc:?})"
                    );
                    assert_eq!(
                        validate_single_language_copy(d_loc, desc),
                        Ok(()),
                        "desc mixed language for {loc:?}: {desc}"
                    );
                    assert_eq!(
                        validate_single_language_copy(d_loc, badge),
                        Ok(()),
                        "badge mixed language for {loc:?}: {badge}"
                    );
                }
            }
        }
    }

    // Ensure Chinese and English descriptions differ for all 4 states.
    for (fw_ok, backend, loaded) in [
        (true, Some(HostFirewallBackend::Ufw), true),
        (false, None, false),
        (false, Some(HostFirewallBackend::Firewalld), true),
        (false, None, true),
    ] {
        let zh = firewall_row_desc_and_badge(fw_ok, backend, loaded, UiLocale::ZhCn).0;
        let en = firewall_row_desc_and_badge(fw_ok, backend, loaded, UiLocale::EnUs).0;
        assert_ne!(zh, en);
    }
}

#[test]
fn security_card_static_copy_and_polkit_dialogs_pass_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for s in [
            tr(loc, "系统安全与隐私保护", "System Security & Privacy"),
            tr(
                loc,
                "核验并一键启停主机防火墙，检查 Polkit 权限认证、加密密钥环与屏幕共享敏感图层自动隐身机制。",
                "Inspect and toggle host firewall via Polkit, and verify secret keyring and screencast privacy block-out.",
            ),
            tr(loc, "刷新", "Refresh"),
            tr(
                loc,
                "重新核验防火墙、密钥环与隐私防护状态",
                "Re-check firewall, keyring, and privacy status",
            ),
            tr(
                loc,
                "已刷新系统安全与隐私防护状态。",
                "Refreshed system security and privacy checks.",
            ),
            tr(loc, "主机网络防火墙 (UFW / firewalld)", "Host Firewall (UFW / firewalld)"),
            tr(loc, "Polkit 图形权限认证代理", "Polkit Authentication Agent"),
            tr(
                loc,
                "提权操作均通过原生会话鉴权弹窗验证当前用户身份。",
                "Privileged actions authenticate cleanly via the session Polkit agent.",
            ),
            tr(
                loc,
                "桌面守护进程当前离线，Polkit 内嵌代理未在会话中运行。",
                "Shell daemon is offline; embedded Polkit agent is currently inactive.",
            ),
            tr(loc, "会话加密密钥环服务", "Session Secret Keyring"),
            tr(loc, "录屏与投屏敏感弹窗自动屏蔽", "Screencast Privacy Protection"),
            tr(
                loc,
                "Niri 合成器自动对通知、剪贴板、AI 侧栏与鉴权弹窗开启投屏隐身保护。",
                "Niri compositor automatically blocks notifications, clipboard, AI drawer, and Polkit from screencasts.",
            ),
            tr(
                loc,
                "未检测到运行中的 Niri 合成器或投屏屏蔽图层规则。",
                "Running Niri compositor or screencast block-out layer rules not detected.",
            ),
            tr(loc, "启用防火墙", "Enable Firewall"),
            tr(loc, "停用防火墙", "Disable Firewall"),
            tr(loc, "启用主机网络防火墙？", "Enable Host Firewall?"),
            tr(loc, "停用主机网络防火墙？", "Disable Host Firewall?"),
            tr(loc, "授权启用", "Enable Firewall"),
            tr(loc, "授权停用", "Disable Firewall"),
            tr(
                loc,
                "已取消 Polkit 授权，防火墙状态未变更。",
                "Polkit authentication cancelled; firewall unchanged.",
            ),
            tr(loc, "配置自动解锁", "Configure Auto-Unlock"),
            tr(
                loc,
                "配置登录密钥环 PAM 自动解锁？",
                "Configure Login Keyring PAM Auto-Unlock?",
            ),
            tr(loc, "授权配置", "Configure PAM"),
            tr(
                loc,
                "登录密钥环 PAM 配置已全部就绪。",
                "Keyring PAM auto-unlock is already configured.",
            ),
            tr(
                loc,
                "已取消 Polkit 授权，PAM 配置未变更。",
                "Polkit authentication cancelled; PAM configuration unchanged.",
            ),
        ] {
            assert_eq!(
                validate_single_language_copy(d_loc, s),
                Ok(()),
                "copy violation for {loc:?}: {s:?}"
            );
        }
    }
}

#[test]
fn security_card_keyring_row_contract_covers_all_states_and_pam_remediation() {
    let pam_missing = KeyringPamStatus {
        pam_module_installed: true,
        greetd_pam_present: true,
        greetd_auth_configured: false,
        greetd_session_configured: false,
        greeter_pam_isolated: false,
        passwd_pam_present: true,
        passwd_sync_configured: false,
    };
    let pam_ready = KeyringPamStatus {
        pam_module_installed: true,
        greetd_pam_present: true,
        greetd_auth_configured: true,
        greetd_session_configured: true,
        greeter_pam_isolated: true,
        passwd_pam_present: true,
        passwd_sync_configured: true,
    };
    assert!(pam_missing.can_apply_pam_remediation());
    assert!(!pam_ready.can_apply_pam_remediation());
    assert!(!KeyringPamStatus::default().can_apply_pam_remediation());

    for state in ALL_KEYRING_STATES {
        for (pam, expect_unlocked_ok) in [(&KeyringPamStatus::default(), true), (&pam_missing, false), (&pam_ready, true)] {
            let audit = KeyringAuditReport {
                state,
                pam: pam.clone(),
                ..KeyringAuditReport::default()
            };
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let (desc, badge, ok) = format_keyring_security_summary(&audit, loc);
                assert!(!desc.is_empty());
                assert!(!badge.is_empty());
                assert_eq!(ok, state == KeyringUnlockState::Unlocked && expect_unlocked_ok);
                assert_eq!(
                    validate_single_language_copy(to_design_locale(loc), &desc),
                    Ok(()),
                    "keyring desc mixed language for {state:?} {loc:?}: {desc:?}"
                );
                assert_eq!(
                    validate_single_language_copy(to_design_locale(loc), badge),
                    Ok(()),
                    "keyring badge mixed language for {state:?} {loc:?}: {badge:?}"
                );
            }
        }
    }
}
