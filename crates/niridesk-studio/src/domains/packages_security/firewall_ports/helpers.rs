//! Pure port parsing, exposure/owner formatters, delete classification, and keyring security
//! summary for `packages_security::firewall_ports`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FirewallBackendKind, FirewallPortRule, KeyringAuditReport, KeyringUnlockState,
    ListeningPortInfo, build_delete_firewalld_port_rule_args,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains::packages_security) enum FirewallPortInputError {
    Empty,
    RangeNotSupported,
    OutOfRange,
    InvalidSyntax,
}

impl FirewallPortInputError {
    pub fn localized_message(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Empty, UiLocale::ZhCn) => "请输入端口号（1-65535，例如 8080）。",
            (Self::Empty, UiLocale::EnUs) => "Enter a port number (1-65535, e.g. 8080).",
            (Self::RangeNotSupported, UiLocale::ZhCn) => {
                "请输入一个端口号，或用短横线连接范围的两个端点。"
            }
            (Self::RangeNotSupported, UiLocale::EnUs) => {
                "Enter a single port or a range such as 8000-8010."
            }
            (Self::OutOfRange, UiLocale::ZhCn) => "端口号必须位于 1 到 65535 之间。",
            (Self::OutOfRange, UiLocale::EnUs) => "Port number must be between 1 and 65535.",
            (Self::InvalidSyntax, UiLocale::ZhCn) => "端口号格式无效，请输入 1-65535 的纯数字。",
            (Self::InvalidSyntax, UiLocale::EnUs) => "Use digits between 1 and 65535.",
        }
    }
}

/// A single endpoint still uses the stricter shared parser. Accept both
/// firewalld and UFW range separators, never mixed lists or reversed bounds.
pub(super) fn parse_firewall_range_input(raw: &str) -> Result<(u16, u16), FirewallPortInputError> {
    let raw = raw.trim();
    let (lo, hi) = raw.split_once(['-', ':']).unwrap_or((raw, raw));
    let lo = parse_firewall_port_input(lo)?;
    let hi = parse_firewall_port_input(hi)?;
    if lo > hi {
        return Err(FirewallPortInputError::RangeNotSupported);
    }
    Ok((lo, hi))
}

pub(in crate::domains::packages_security) fn parse_firewall_port_input(
    raw: &str,
) -> Result<u16, FirewallPortInputError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FirewallPortInputError::Empty);
    }
    if trimmed.contains(':') || trimmed.contains('-') {
        return Err(FirewallPortInputError::RangeNotSupported);
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(FirewallPortInputError::InvalidSyntax);
    }
    let val = trimmed
        .parse::<u32>()
        .map_err(|_| FirewallPortInputError::OutOfRange)?;
    if !(1..=65535).contains(&val) {
        return Err(FirewallPortInputError::OutOfRange);
    }
    Ok(val as u16)
}

pub(in crate::domains::packages_security) fn sort_listening_ports(ports: &mut [ListeningPortInfo]) {
    ports.sort_by(|a, b| {
        b.is_public_bind
            .cmp(&a.is_public_bind)
            .then_with(|| a.port.cmp(&b.port))
            .then_with(|| a.proto.cmp(&b.proto))
            .then_with(|| a.local_addr.cmp(&b.local_addr))
    });
}

pub(in crate::domains::packages_security) fn format_listening_endpoint(
    info: &ListeningPortInfo,
) -> String {
    let addr = info.local_addr.as_str();
    if addr.contains(':') && !(addr.starts_with('[') && addr.ends_with(']')) {
        format!("[{addr}]:{}", info.port)
    } else {
        format!("{addr}:{}", info.port)
    }
}

pub(in crate::domains::packages_security) fn format_process_owner(
    info: &ListeningPortInfo,
    loc: UiLocale,
) -> (String, bool) {
    let pname = info.process_name.trim();
    match (pname.is_empty(), info.pid) {
        (true, None) => (
            tr(loc, "系统内核或特权套接字", "System or privileged socket").to_string(),
            false,
        ),
        (true, Some(pid)) => (format!("PID {pid}"), true),
        (false, Some(pid)) => (format!("{pname} · PID {pid}"), true),
        (false, None) => (pname.to_string(), true),
    }
}

pub(in crate::domains::packages_security) fn format_ports_exposure_badges(
    public_cnt: usize,
    loopback_cnt: usize,
    loc: UiLocale,
) -> (String, String) {
    let pub_txt = match loc {
        UiLocale::ZhCn => format!("公网暴露 {public_cnt}"),
        UiLocale::EnUs => format!("{public_cnt} Public"),
    };
    let loop_txt = match loc {
        UiLocale::ZhCn => format!("仅本机 {loopback_cnt}"),
        UiLocale::EnUs => format!("{loopback_cnt} Loopback"),
    };
    (pub_txt, loop_txt)
}

pub(in crate::domains::packages_security) fn firewall_backend_badge_text(
    backend: FirewallBackendKind,
    loc: UiLocale,
) -> &'static str {
    match backend {
        FirewallBackendKind::Ufw => "UFW",
        FirewallBackendKind::Firewalld => "firewalld",
        FirewallBackendKind::None => tr(loc, "未安装防火墙", "No Firewall"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::domains::packages_security) enum FirewallRuleDeleteKind {
    Ufw(u32),
    Firewalld(String),
    FirewalldUnsupported,
    None,
}

pub(in crate::domains::packages_security) fn classify_firewall_rule_delete(
    backend: FirewallBackendKind,
    rule: &FirewallPortRule,
) -> FirewallRuleDeleteKind {
    match (backend, rule.rule_num) {
        (FirewallBackendKind::Ufw, Some(num)) => FirewallRuleDeleteKind::Ufw(num),
        (FirewallBackendKind::Firewalld, _) => {
            if build_delete_firewalld_port_rule_args(&rule.target).is_ok() {
                FirewallRuleDeleteKind::Firewalld(rule.target.clone())
            } else {
                FirewallRuleDeleteKind::FirewalldUnsupported
            }
        }
        _ => FirewallRuleDeleteKind::None,
    }
}

pub(in crate::domains::packages_security) fn format_keyring_security_summary(
    audit: &KeyringAuditReport,
    loc: UiLocale,
) -> (String, &'static str, bool) {
    let badge = match audit.state {
        KeyringUnlockState::Unlocked => tr(loc, "已解锁", "Unlocked"),
        KeyringUnlockState::Locked => tr(loc, "已锁定", "Locked"),
        KeyringUnlockState::LoginCollectionMissing => tr(loc, "未创建", "Missing"),
        KeyringUnlockState::ServiceInactive => tr(loc, "未运行", "Inactive"),
        KeyringUnlockState::NotInstalled => tr(loc, "未安装", "Not Installed"),
        KeyringUnlockState::Indeterminate => tr(loc, "无法判定", "Indeterminate"),
    };

    let base_desc = match audit.state {
        KeyringUnlockState::Unlocked => tr(
            loc,
            "登录密钥环已解锁，浏览器与桌面应用可直接读取机密存储且无须重复输入密码。",
            "Login keyring is unlocked; browsers and desktop apps can access secrets without password prompts.",
        ),
        KeyringUnlockState::Locked => tr(
            loc,
            "登录密钥环当前处于锁定状态，启动浏览器或同步应用时将弹出密码授权框。",
            "Login keyring is currently locked; launching browsers or sync apps will prompt for a password.",
        ),
        KeyringUnlockState::LoginCollectionMissing => tr(
            loc,
            "机密服务在线，但尚未创建默认登录密钥环集合（首次保存机密时将自动建立）。",
            "Secret Service is active, but no Login Collection exists yet (created on first saved secret).",
        ),
        KeyringUnlockState::ServiceInactive => tr(
            loc,
            "已检测到密钥环组件，但当前 D-Bus 会话总线上的机密服务未运行。",
            "Keyring binaries are installed, but org.freedesktop.secrets currently has no active D-Bus owner.",
        ),
        KeyringUnlockState::NotInstalled => tr(
            loc,
            "未检测到密钥环守护程序与 PAM 模块（最小化系统已安全降级）。",
            "Keyring daemon and PAM module are not installed (gracefully degraded on minimal systems).",
        ),
        KeyringUnlockState::Indeterminate => tr(
            loc,
            "无法访问 D-Bus 会话总线或读取登录密钥环锁定属性，当前状态无法判定。",
            "Unable to query session D-Bus or Login Collection lock state; status is indeterminate.",
        ),
    };

    let pam_note = if audit.pam.pam_module_installed && audit.pam.greetd_pam_present {
        if audit.pam.greetd_autounlock_ready() && audit.pam.passwd_sync_configured {
            if audit.pam.greeter_pam_isolated {
                Some(tr(
                    loc,
                    "greetd 登录 PAM 自动解锁、登录器隔离与账户改密同步均已就绪。",
                    "greetd PAM auto-unlock, greeter isolation, and password sync are all configured.",
                ))
            } else {
                Some(tr(
                    loc,
                    "greetd 登录 PAM 自动解锁与改密同步已就绪（可补充独立登录器 PAM 隔离以消除日志提示）。",
                    "greetd PAM auto-unlock and password sync are active (optional greeter PAM isolation available).",
                ))
            }
        } else if audit.pam.greetd_autounlock_ready() {
            Some(tr(
                loc,
                "greetd 登录 PAM 自动解锁已就绪；建议补充账户改密同步以防日后密码失配。",
                "greetd PAM auto-unlock is ready; consider adding password-change sync in /etc/pam.d/passwd.",
            ))
        } else {
            Some(tr(
                loc,
                "检测到 greetd 登录栈尚未接入 pam_gnome_keyring.so，重启登录后可能需要手动解锁。",
                "greetd PAM stack does not hook pam_gnome_keyring.so yet; logins may require manual unlock.",
            ))
        }
    } else {
        None
    };

    let desc = match pam_note {
        Some(note) => match loc {
            UiLocale::ZhCn => format!("{base_desc} {note}"),
            UiLocale::EnUs => format!("{base_desc} {note}"),
        },
        None => base_desc.to_string(),
    };

    let pam_missing_for_greetd = audit.pam.pam_module_installed
        && audit.pam.greetd_pam_present
        && !audit.pam.greetd_autounlock_ready();
    let ok = audit.state == KeyringUnlockState::Unlocked && !pam_missing_for_greetd;

    (desc, badge, ok)
}
