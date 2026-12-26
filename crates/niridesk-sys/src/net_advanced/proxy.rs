//! Isolated User-Session System Proxy Drop-in (`net_advanced::proxy`).
//!
//! - **What this file owns**: Strict validation, parsing, rendering, atomic `0o600` persistence,
//!   and clean removal of `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf`.
//! - **Fault-isolation boundary**: Never touches sibling `environment.d/*.conf` drop-ins and
//!   rejects symlinks on read, write, or removal.

use std::collections::HashSet;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

use super::hosts::validate_hosts_hostname;
use super::{PROXY_ALLOWED_SCHEMES, PROXY_DROPIN_REL_PATH};

/// Isolated user-session system proxy configuration stored exclusively in
/// `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxyConfig {
    pub enabled: bool,
    pub http_proxy: String,
    pub https_proxy: String,
    pub all_proxy: String,
    pub no_proxy: String,
}

fn xdg_config_home() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config")
}

/// Resolve the isolated drop-in path (`$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf`).
pub fn default_proxy_dropin_path() -> PathBuf {
    xdg_config_home().join(PROXY_DROPIN_REL_PATH)
}

fn contains_forbidden_env_chars(raw: &str) -> bool {
    raw.chars().any(|c| {
        c.is_control()
            || super::is_bidi_format_char(c)
            || matches!(
                c,
                '\0' | '\n' | '\r' | '"' | '\'' | '$' | '`' | '\\' | ';' | '#' | '&' | '|'
            )
    })
}

/// Validate a proxy URL (`http://`, `https://`, `socks4://`, `socks4a://`, `socks5://`, `socks5h://`)
/// requiring a valid IPv4/IPv6/RFC-1123 host and explicit port `1..=65535`.
pub fn validate_proxy_url(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 512
        || trimmed.chars().any(char::is_whitespace)
        || contains_forbidden_env_chars(trimmed)
        || trimmed.contains('?')
    {
        return Err(SystemOpsError::Validation(format!(
            "proxy URL contains invalid characters or whitespace: {trimmed:?}"
        )));
    }

    let Some((scheme_raw, rest_raw)) = trimmed.split_once("://") else {
        return Err(SystemOpsError::Validation(format!(
            "proxy URL must include scheme://host:port: {trimmed:?}"
        )));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if !PROXY_ALLOWED_SCHEMES.contains(&scheme.as_str()) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported proxy scheme '{scheme}' (expected http, https, or socks5)"
        )));
    }

    let authority = rest_raw.strip_suffix('/').unwrap_or(rest_raw);
    if authority.is_empty() || authority.contains('/') {
        return Err(SystemOpsError::Validation(format!(
            "proxy URL must not contain a path segment: {trimmed:?}"
        )));
    }

    let (userinfo_opt, host_port) = match authority.rsplit_once('@') {
        Some((ui, hp)) => {
            if ui.is_empty() || hp.is_empty() || ui.contains('@') {
                return Err(SystemOpsError::Validation(format!(
                    "malformed credentials in proxy URL: {trimmed:?}"
                )));
            }
            (Some(ui), hp)
        }
        None => (None, authority),
    };

    let (host, port_str) = if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((v6_raw, tail)) = after_open.split_once(']') else {
            return Err(SystemOpsError::Validation(format!(
                "unclosed IPv6 bracket in proxy URL: {trimmed:?}"
            )));
        };
        if v6_raw.parse::<Ipv6Addr>().is_err() {
            return Err(SystemOpsError::Validation(format!(
                "invalid IPv6 host '{v6_raw}' in proxy URL"
            )));
        }
        let Some(port_s) = tail.strip_prefix(':') else {
            return Err(SystemOpsError::Validation(format!(
                "proxy URL requires an explicit :port: {trimmed:?}"
            )));
        };
        (format!("[{v6_raw}]"), port_s)
    } else {
        let Some((h, p)) = host_port.rsplit_once(':') else {
            return Err(SystemOpsError::Validation(format!(
                "proxy URL requires an explicit :port: {trimmed:?}"
            )));
        };
        if h.parse::<Ipv4Addr>().is_err() && validate_hosts_hostname(h).is_err() {
            return Err(SystemOpsError::Validation(format!(
                "invalid proxy host '{h}'"
            )));
        }
        (h.to_string(), p)
    };

    if port_str.is_empty() || !port_str.chars().all(|c| c.is_ascii_digit()) {
        return Err(SystemOpsError::Validation(format!(
            "invalid port '{port_str}' in proxy URL"
        )));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        SystemOpsError::Validation(format!("proxy port '{port_str}' out of range 1..=65535"))
    })?;
    if port == 0 {
        return Err(SystemOpsError::Validation(
            "proxy port must be between 1 and 65535".into(),
        ));
    }

    let trailing = if rest_raw.ends_with('/') { "/" } else { "" };
    Ok(match userinfo_opt {
        Some(ui) => format!("{scheme}://{ui}@{host}:{port}{trailing}"),
        None => format!("{scheme}://{host}:{port}{trailing}"),
    })
}

fn is_valid_cidr_token(tok: &str) -> bool {
    let Some((ip_s, mask_s)) = tok.split_once('/') else {
        return false;
    };
    if mask_s.is_empty() || !mask_s.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let Ok(mask) = mask_s.parse::<u8>() else {
        return false;
    };
    match ip_s.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => mask <= 32,
        Ok(IpAddr::V6(_)) => mask <= 128,
        Err(_) => false,
    }
}

fn validate_single_no_proxy_token(tok: &str) -> Result<(), SystemOpsError> {
    if tok == "*" || tok.parse::<IpAddr>().is_ok() || is_valid_cidr_token(tok) {
        return Ok(());
    }
    if tok.starts_with('[') && tok.ends_with(']') {
        let inner = &tok[1..tok.len() - 1];
        if inner.parse::<Ipv6Addr>().is_ok() {
            return Ok(());
        }
    }
    let (has_leading_dot, host_part) = match tok.strip_prefix('.') {
        Some(after_dot) => (true, after_dot),
        None => (false, tok),
    };
    let host_only = match host_part.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            let port: u16 = p.parse().map_err(|_| {
                SystemOpsError::Validation(format!("invalid port in NO_PROXY entry '{tok}'"))
            })?;
            if port == 0 {
                return Err(SystemOpsError::Validation(format!(
                    "port 0 is invalid in NO_PROXY entry '{tok}'"
                )));
            }
            h
        }
        _ => host_part,
    };
    if host_only.parse::<IpAddr>().is_ok() {
        return if has_leading_dot {
            Err(SystemOpsError::Validation(format!(
                "invalid leading dot on IP NO_PROXY entry '{tok}'"
            )))
        } else {
            Ok(())
        };
    }
    if validate_hosts_hostname(host_only).is_ok() {
        return Ok(());
    }
    Err(SystemOpsError::Validation(format!(
        "invalid NO_PROXY entry '{tok}'"
    )))
}

/// Validate and normalize a comma-separated `NO_PROXY` bypass list.
pub fn validate_no_proxy_list(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 1024 || contains_forbidden_env_chars(trimmed) {
        return Err(SystemOpsError::Validation(
            "NO_PROXY contains forbidden control or shell characters".into(),
        ));
    }
    let mut normalized = Vec::new();
    let mut seen = HashSet::new();
    for part in trimmed.split(',') {
        let item = part.trim();
        if item.is_empty() {
            return Err(SystemOpsError::Validation(
                "NO_PROXY must not contain empty comma-separated items".into(),
            ));
        }
        if item.chars().any(char::is_whitespace) {
            return Err(SystemOpsError::Validation(format!(
                "NO_PROXY item '{item}' must not contain whitespace"
            )));
        }
        validate_single_no_proxy_token(item)?;
        if seen.insert(item.to_ascii_lowercase()) {
            normalized.push(item.to_string());
        }
    }
    Ok(normalized.join(","))
}

/// Validate a [`SystemProxyConfig`] payload and normalize its fields.
pub fn validate_system_proxy_config(
    cfg: &SystemProxyConfig,
) -> Result<SystemProxyConfig, SystemOpsError> {
    let http_proxy = validate_proxy_url(&cfg.http_proxy)?;
    let https_proxy = validate_proxy_url(&cfg.https_proxy)?;
    let all_proxy = validate_proxy_url(&cfg.all_proxy)?;
    let no_proxy = validate_no_proxy_list(&cfg.no_proxy)?;

    if cfg.enabled && http_proxy.is_empty() && https_proxy.is_empty() && all_proxy.is_empty() {
        return Err(SystemOpsError::Validation(
            "enable requires at least one HTTP, HTTPS, or SOCKS5/ALL proxy URL".into(),
        ));
    }

    Ok(SystemProxyConfig {
        enabled: cfg.enabled,
        http_proxy,
        https_proxy,
        all_proxy,
        no_proxy,
    })
}

fn unquote_env_value(raw: &str) -> String {
    let t = raw.trim();
    let inner = if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].trim()
    } else {
        t
    };
    inner
        .chars()
        .filter(|&c| !c.is_control() && !super::is_bidi_format_char(c))
        .collect()
}

/// Parse `~/.config/environment.d/60-niridesk-proxy.conf` contents into [`SystemProxyConfig`].
pub fn parse_proxy_environment_d_conf(raw: &str) -> SystemProxyConfig {
    let mut http_upper = None;
    let mut http_lower = None;
    let mut https_upper = None;
    let mut https_lower = None;
    let mut all_upper = None;
    let mut all_lower = None;
    let mut no_upper = None;
    let mut no_lower = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = unquote_env_value(val);
        match key {
            "HTTP_PROXY" => http_upper = Some(val),
            "http_proxy" => http_lower = Some(val),
            "HTTPS_PROXY" => https_upper = Some(val),
            "https_proxy" => https_lower = Some(val),
            "ALL_PROXY" => all_upper = Some(val),
            "all_proxy" => all_lower = Some(val),
            "NO_PROXY" => no_upper = Some(val),
            "no_proxy" => no_lower = Some(val),
            _ => {}
        }
    }

    let http_proxy = http_upper.or(http_lower).unwrap_or_default();
    let https_proxy = https_upper.or(https_lower).unwrap_or_default();
    let all_proxy = all_upper.or(all_lower).unwrap_or_default();
    let no_proxy = no_upper.or(no_lower).unwrap_or_default();
    let enabled = !http_proxy.is_empty() || !https_proxy.is_empty() || !all_proxy.is_empty();

    SystemProxyConfig {
        enabled,
        http_proxy,
        https_proxy,
        all_proxy,
        no_proxy,
    }
}

/// Render validated `systemd` `environment.d` drop-in text with uppercase & lowercase mirrors.
pub fn render_proxy_environment_d_conf(cfg: &SystemProxyConfig) -> Result<String, SystemOpsError> {
    let clean = validate_system_proxy_config(&SystemProxyConfig {
        enabled: true,
        ..cfg.clone()
    })?;

    let mut out = String::from(
        "# Managed by NiriDesk Studio · Isolated User-Session System Proxy Drop-in\n\
         # Safe to remove independently without affecting any sibling environment.d files.\n",
    );
    if !clean.http_proxy.is_empty() {
        out.push_str(&format!(
            "HTTP_PROXY={}\nhttp_proxy={}\n",
            clean.http_proxy, clean.http_proxy
        ));
    }
    if !clean.https_proxy.is_empty() {
        out.push_str(&format!(
            "HTTPS_PROXY={}\nhttps_proxy={}\n",
            clean.https_proxy, clean.https_proxy
        ));
    }
    if !clean.all_proxy.is_empty() {
        out.push_str(&format!(
            "ALL_PROXY={}\nall_proxy={}\n",
            clean.all_proxy, clean.all_proxy
        ));
    }
    if !clean.no_proxy.is_empty() {
        out.push_str(&format!(
            "NO_PROXY={}\nno_proxy={}\n",
            clean.no_proxy, clean.no_proxy
        ));
    }
    Ok(out)
}

/// Read the isolated proxy configuration from an explicit drop-in file path.
/// Rejects symlinks (matching [`apply_system_proxy_config_at`]), returning the disabled default.
pub fn probe_system_proxy_config_at(path: &Path) -> SystemProxyConfig {
    let Ok(raw) = crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, true) else {
        return SystemProxyConfig {
            enabled: false,
            http_proxy: String::new(),
            https_proxy: String::new(),
            all_proxy: String::new(),
            no_proxy: "localhost,127.0.0.1,::1".to_string(),
        };
    };
    parse_proxy_environment_d_conf(&raw)
}

/// Read `~/.config/environment.d/60-niridesk-proxy.conf`.
pub fn probe_system_proxy_config() -> SystemProxyConfig {
    probe_system_proxy_config_at(&default_proxy_dropin_path())
}

/// Enable (atomic write) or disable (isolated file removal) a proxy drop-in at `path`.
pub fn apply_system_proxy_config_at(
    path: &Path,
    cfg: &SystemProxyConfig,
) -> Result<(), SystemOpsError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to modify symlinked proxy drop-in: {}",
            path.display()
        )));
    }

    if !cfg.enabled {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(SystemOpsError::Io(e)),
        }
    }

    let rendered = render_proxy_environment_d_conf(cfg)?;
    // Reject symlink targets at write time to close the TOCTOU window after `symlink_metadata`.
    crate::fs_safe::atomic_write_bytes_strict(path, rendered.as_bytes(), 0o600, true)?;
    Ok(())
}

/// Apply or remove `~/.config/environment.d/60-niridesk-proxy.conf` atomically.
pub fn apply_system_proxy_config(cfg: &SystemProxyConfig) -> Result<(), SystemOpsError> {
    apply_system_proxy_config_at(&default_proxy_dropin_path(), cfg)
}
