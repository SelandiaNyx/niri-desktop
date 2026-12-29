//! One reviewed static hostname change, with an inverse bound to the
//! observed file. The pretty name, transient DHCP name and /etc/hosts
//! are never written. Local probes cannot activate hostnamed.
//! The authenticated operation and evidence remain opaque to the GUI.

mod evidence;
#[cfg(test)]
mod tests;
mod transaction;

use super::identity_probe::validate_rfc1123_hostname;
use HostnameIssue::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostnameIssue {
    Unavailable,
    Invalid,
    Custom,
    Transient,
    Alias,
    AliasesUnavailable,
    Same,
    Changed,
    Busy,
    Cancelled,
    Unauthorized,
    TimedOut,
    Unconfirmed,
}

#[derive(Clone, PartialEq, Eq)]
pub struct HostnameState {
    current: String,
    saved: Option<String>,
    stamp: Option<evidence::Stamp>,
    aliases: String,
    old_alias: bool,
}

impl HostnameState {
    /// Display-only fallback for custom, untrusted or transient identity
    /// records. Returning a string cannot grant a reviewable state.
    pub async fn display_only() -> Option<String> {
        tokio::task::spawn_blocking(|| {
            evidence::display_only(std::path::Path::new("/proc/sys/kernel/hostname"))
        })
        .await
        .ok()
        .flatten()
    }

    pub fn current(&self) -> &str {
        &self.current
    }
    pub fn saved(&self) -> Option<&str> {
        self.saved.as_deref()
    }
    pub fn has_host_mapping(&self) -> bool {
        self.old_alias
    }

    /// Triggered by the review button. Carry the original observation across
    /// the asynchronous probe. No authority comes from entry or label text.
    pub async fn prepare(&self, proposed: &str) -> Result<HostnameChange, HostnameIssue> {
        let target = validate_target(proposed)?;
        if self.current == target {
            return Err(Same);
        }
        let next = target.clone();
        let checked = tokio::task::spawn_blocking(move || evidence::inspect(Some(&next)))
            .await
            .map_err(|_| Unavailable)??;
        if self != &checked {
            return Err(Changed);
        }
        let change = HostnameChange {
            before: self.clone(),
            desired: Some(target.clone()),
            kernel: target,
        };
        change.check().await?;
        Ok(change)
    }
}

/// A default or transient name is not enough evidence that a static file
/// exists. If it is missing, the review verifies the true fallback via D-Bus.
pub async fn read_hostname_state() -> Result<HostnameState, HostnameIssue> {
    tokio::task::spawn_blocking(|| evidence::inspect(None))
        .await
        .map_err(|_| Unavailable)?
}

fn validate_target(name: &str) -> Result<String, HostnameIssue> {
    let clean = validate_rfc1123_hostname(name).map_err(|_| Invalid)?;
    if clean.bytes().all(|b| b.is_ascii_digit())
        || matches!(
            clean.to_ascii_lowercase().as_str(),
            "localhost"
                | "localhost4"
                | "localhost6"
                | "ip6-localhost"
                | "ip6-loopback"
                | "ip6-localnet"
                | "ip6-mcastprefix"
                | "ip6-allnodes"
                | "ip6-allrouters"
                | "ip6-allhosts"
                | "broadcasthost"
        )
    {
        return Err(Invalid);
    }
    Ok(clean)
}

#[derive(Clone)]
pub struct HostnameChange {
    before: HostnameState,
    // Only an internally generated undo may clear a previously absent file.
    desired: Option<String>,
    kernel: String,
}

impl HostnameChange {
    pub fn before(&self) -> &HostnameState {
        &self.before
    }
    pub fn desired(&self) -> Option<&str> {
        self.desired.as_deref()
    }
    pub fn resulting_name(&self) -> &str {
        &self.kernel
    }
}
