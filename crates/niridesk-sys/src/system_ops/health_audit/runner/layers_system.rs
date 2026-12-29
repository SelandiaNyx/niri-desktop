//! Pure Layer 6–7 `HealthAuditItem` builders for `health_audit::runner`.
//!
//! - **What this file owns**: Item construction and single-language zh/en copy for Layer 6
//!   (Storage, ZRAM, THP & `.pacnew`/`.pacsave` maintenance) and Layer 7 (Security, Polkit,
//!   Keyring, Firewall & Niri/Session config integrity).
//! - **Explicitly does NOT touch**: System probes (`probes.rs`) or Layers 1–5 (`layers_desktop.rs`).
//! - **Safety & compatibility boundaries**: Preserves all stable English tokens consumed by Studio
//!   auto-fix classifiers (e.g. `THP: always`, `ZRAM: active`, `pending .pacnew/.pacsave: <N>`,
//!   `Firewall: disabled`, `Niri guards: ok`, `Session env: ok (...)`) and passes every item
//!   through [`sanitize_audit_item`].

use super::super::super::bootstrap_tier::BootstrapProfileRecord;
use super::super::super::keyring_audit::KeyringUnlockState;
use super::super::super::storage_and_packages::RemoteSecurityReport;
use super::super::types_and_guards::{
    AuditSeverity, HealthAuditItem, NiriGuardsAudit, SessionEnvAudit,
};
use super::sanitize_and_io::sanitize_audit_item;

/// Layer 6: Storage, ZRAM, vm.swappiness, Btrfs async discard, THP & `.pacnew`/`.pacsave`.
pub(super) fn build_layer6_storage_maintenance(
    zram_active: bool,
    swappiness: u32,
    btrfs_async_discard: bool,
    thp_mode: &'static str,
    pac_pending_count: Option<(usize, bool)>,
) -> HealthAuditItem {
    let thp_zh = match thp_mode {
        "always" => "全局常开",
        "madvise" => "按需模式",
        "never" => "已关闭",
        _ => "未启用",
    };
    let layer6_ok = zram_active && thp_mode != "always" && pac_pending_count == Some((0, false));
    let (pac_zh, pac_en) = match pac_pending_count {
        None | Some((0, true)) => (
            "未知，未完成扫描".to_string(),
            "unknown (scan incomplete)".to_string(),
        ),
        Some((n, true)) => (
            format!("至少 {n} 项"),
            format!("{n} or more (scan incomplete)"),
        ),
        Some((n, false)) => (format!("{n} 项"), n.to_string()),
    };
    let mut layer6_hints_zh: Vec<String> = Vec::new();
    let mut layer6_hints_en: Vec<String> = Vec::new();
    if thp_mode == "always" {
        layer6_hints_zh.push(
            "检测到内核透明大页处于全局常开模式，部分游戏运行时可能出现跨核页表抖动；建议按指引部署按需透明大页配置".to_string(),
        );
        layer6_hints_en.push(
            "Kernel THP is set to always (common on linux-zen), which can cause Wine/Unity TLB shootdown stalls; deploy systemd/tmpfiles/99-niridesk-thp-madvise.conf".to_string(),
        );
    }
    if !zram_active {
        layer6_hints_zh.push("未检测到已激活的 ZRAM 压缩交换设备".to_string());
        layer6_hints_en.push("No active ZRAM compressed swap device detected".to_string());
    }
    if pac_pending_count != Some((0, false)) {
        layer6_hints_zh
            .push("可在配置与诊断页面重新扫描并按需对比公开文件，敏感内容不会读取。".into());
        layer6_hints_en.push("Rescan package files in Configs & Audit and compare public text on request. Protected contents stay closed.".into());
    }
    sanitize_audit_item(HealthAuditItem {
        layer_index: 6,
        layer_zh: "存储、交换与系统维护".to_string(),
        layer_en: "Storage, Swap & Maintenance".to_string(),
        title_zh: "ZRAM、透明大页与 pacnew 巡检".to_string(),
        title_en: "ZRAM, THP & .pacnew Maintenance".to_string(),
        severity: if layer6_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "ZRAM：{}，vm.swappiness={}，Btrfs 异步 TRIM：{}，透明大页：{}，待处理 pacnew/pacsave：{}",
            if zram_active {
                "已激活"
            } else {
                "未激活"
            },
            swappiness,
            if btrfs_async_discard {
                "已启用"
            } else {
                "未检测"
            },
            thp_zh,
            pac_zh
        ),
        detail_en: format!(
            "ZRAM: {}, vm.swappiness={}, Btrfs async discard: {}, THP: {}, pending .pacnew/.pacsave: {}",
            if zram_active { "active" } else { "inactive" },
            swappiness,
            if btrfs_async_discard {
                "enabled"
            } else {
                "not detected"
            },
            thp_mode,
            pac_en
        ),
        hint_zh: layer6_hints_zh.join("；"),
        hint_en: layer6_hints_en.join("; "),
    })
}

/// Layer 7: Firewall, Polkit, Keyring, Niri guards, Session `environment.d` & bootstrap tier.
pub(super) fn build_layer7_security_integrity(
    polkitd_ok: bool,
    sec: &RemoteSecurityReport,
    niri_guards: &NiriGuardsAudit,
    session_env: &SessionEnvAudit,
    bootstrap_record: Option<BootstrapProfileRecord>,
) -> HealthAuditItem {
    let firewall_ok =
        (sec.ufw_service_active && sec.ufw_conf_enabled == Some(true)) || sec.firewalld_active;
    let keyring_state = sec.keyring_audit.state;
    // Neither direct nor inherited rules guarantee a password token for this session.
    let keyring_locked = keyring_state == KeyringUnlockState::Locked;
    let kdl_invalid = !niri_guards.invalid.is_empty();
    let kdl_missing = !niri_guards.missing.is_empty();
    let env_invalid = !session_env.invalid.is_empty();

    let niri_guards_zh = if kdl_invalid {
        format!("异常（{}）", niri_guards.invalid.join("、"))
    } else if kdl_missing {
        format!("缺失（{}）", niri_guards.missing.join("、"))
    } else {
        "全部就绪".to_string()
    };
    let niri_guards_en = if kdl_invalid {
        format!("invalid ({})", niri_guards.invalid.join(", "))
    } else if kdl_missing {
        format!("missing ({})", niri_guards.missing.join(", "))
    } else {
        "ok".to_string()
    };

    let session_env_zh = if env_invalid {
        format!("异常（{}）", session_env.invalid.join("、"))
    } else if session_env.present_ok.is_empty() {
        "未启用".to_string()
    } else {
        format!("已校验（{}）", session_env.present_ok.join("、"))
    };
    let session_env_en = if env_invalid {
        format!("invalid ({})", session_env.invalid.join(", "))
    } else if session_env.present_ok.is_empty() {
        "not configured".to_string()
    } else {
        format!("ok ({})", session_env.present_ok.join(", "))
    };

    let layer7_sev = if kdl_invalid || env_invalid {
        AuditSeverity::Error
    } else if !polkitd_ok || !firewall_ok || keyring_locked || kdl_missing {
        AuditSeverity::Warn
    } else {
        AuditSeverity::Ok
    };

    let (hint_zh, hint_en) = build_layer7_hints(
        polkitd_ok,
        firewall_ok,
        keyring_state,
        niri_guards,
        session_env,
    );

    let (tier_zh, tier_en) = match bootstrap_record {
        Some(rec) => (
            rec.profile.label_zh().to_string(),
            format!("{} (0 AUR)", rec.profile.label_en()),
        ),
        None => (
            "手动部署（官方仓库零 AUR）".to_string(),
            "Manual Deploy (Official Repos, 0 AUR)".to_string(),
        ),
    };

    sanitize_audit_item(HealthAuditItem {
        layer_index: 7,
        layer_zh: "安全与配置完整性".to_string(),
        layer_en: "Security & Config Integrity".to_string(),
        title_zh: "防火墙、Polkit 与 Niri 会话规则".to_string(),
        title_en: "Firewall, Polkit & Session Configs".to_string(),
        severity: layer7_sev,
        detail_zh: format!(
            "Polkit：{}，防火墙保护：{}，密钥环：{}，Niri 守护配置：{}，会话环境规则：{}，引导档位：{}",
            if polkitd_ok { "运行中" } else { "未运行" },
            if firewall_ok {
                "已开启"
            } else {
                "未开启"
            },
            keyring_state.short_label(true),
            niri_guards_zh,
            session_env_zh,
            tier_zh
        ),
        detail_en: format!(
            "Polkit: {}, Firewall: {}, Secret Keyring: {}, Niri guards: {}, Session env: {}, Bootstrap tier: {}",
            if polkitd_ok { "active" } else { "inactive" },
            if firewall_ok { "enabled" } else { "disabled" },
            keyring_state.short_label(false),
            niri_guards_en,
            session_env_en,
            tier_en
        ),
        hint_zh,
        hint_en,
    })
}

fn build_layer7_hints(
    polkitd_ok: bool,
    firewall_ok: bool,
    keyring_state: KeyringUnlockState,

    niri_guards: &NiriGuardsAudit,
    session_env: &SessionEnvAudit,
) -> (String, String) {
    let mut zh: Vec<String> = Vec::new();
    let mut en: Vec<String> = Vec::new();
    if !firewall_ok {
        zh.push("建议启用 UFW 或 firewalld 主机防火墙保护".to_string());
        en.push("Consider enabling UFW or Firewalld host firewall protection".to_string());
    }
    if !polkitd_ok {
        zh.push("Polkit 权限服务未运行，系统级配置鉴权将不可用".to_string());
        en.push(
            "Polkit authority service is inactive; privileged config writes will be unavailable"
                .to_string(),
        );
    }
    if keyring_state == KeyringUnlockState::Locked {
        zh.push(
            "登录密钥环已锁定。应用可能请求密码，可在「软件包与安全」查看登录规则。".to_string(),
        );
        en.push("The login keyring is locked. Apps may request a password. Review login rules in Packages & Security.".to_string());
    }
    if !niri_guards.invalid.is_empty() {
        zh.push(format!(
            "检测到 Niri 独立规则语法或链接异常（{}），请在配置编辑器中修复",
            niri_guards.invalid.join("、")
        ));
        en.push(format!(
            "Niri guard KDL syntax or symlink check failed ({}); inspect in Configs & Audit",
            niri_guards.invalid.join(", ")
        ));
    } else if !niri_guards.missing.is_empty() {
        zh.push(format!(
            "部分 Niri 独立规则文件尚未创建（{}），可在配置编辑器或窗口规则页面生成",
            niri_guards.missing.join("、")
        ));
        en.push(format!(
            "Optional Niri guard file(s) absent ({}); create or manage them in Studio Configs",
            niri_guards.missing.join(", ")
        ));
    }
    if !session_env.invalid.is_empty() {
        zh.push(format!(
            "检测到会话环境配置异常（{}），请在配置编辑器核对语法与权限边界",
            session_env.invalid.join("、")
        ));
        en.push(format!(
            "Session environment drop-in failed sanity check ({}); verify syntax and symlink safety in Configs",
            session_env.invalid.join(", ")
        ));
    }
    (zh.join("；"), en.join("; "))
}
