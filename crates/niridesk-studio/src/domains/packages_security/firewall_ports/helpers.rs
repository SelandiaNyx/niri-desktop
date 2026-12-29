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
    use KeyringUnlockState::*;
    let (message, badge) = match audit.state {
        Unlocked => (
            tr(
                loc,
                "登录密钥环当前已解锁。下次登录时的状态取决于登录方式。",
                "The login keyring is unlocked now. Its next state depends on how you sign in.",
            ),
            tr(loc, "已解锁", "Unlocked"),
        ),
        Locked => (
            tr(
                loc,
                "登录密钥环已锁定。下次可用账户密码登录，指纹无法提供密钥环所需的密码。",
                "The login keyring is locked. Try signing in with your password next time. A fingerprint cannot supply a keyring password.",
            ),
            tr(loc, "已锁定", "Locked"),
        ),
        LoginCollectionMissing => (
            tr(
                loc,
                "服务正在运行，未找到标准登录密钥环。其他密钥环可能仍可用。",
                "The service is running but no standard login keyring was found. Other keyrings may still be available.",
            ),
            tr(loc, "未找到", "Not found"),
        ),
        ServiceInactive => (
            tr(
                loc,
                "密钥环服务未运行。检查不会启动服务。",
                "The keyring service is inactive. This check does not start it.",
            ),
            tr(loc, "未运行", "Inactive"),
        ),
        NotInstalled => (
            tr(
                loc,
                "未检测到本机密钥环组件或正在运行的服务。",
                "No local keyring components or running service were detected.",
            ),
            tr(loc, "未检测到", "Not detected"),
        ),
        Indeterminate => (
            tr(
                loc,
                "无法核实登录密钥环的锁定状态，可稍后刷新。",
                "The login keyring state could not be verified. Try refreshing later.",
            ),
            tr(loc, "无法判定", "Unknown"),
        ),
    };
    // The provider's live lock bit cannot establish an automatic unlock
    // policy. Conversely, a custom login stack need not be broken.
    (message.into(), badge, audit.state == Unlocked)
}
