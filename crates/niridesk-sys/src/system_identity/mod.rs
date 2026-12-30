//! System identity and OS metadata. Hostname and network-time changes
//! use separate service transactions. No desktop configuration is loaded.

mod bus;
mod network_time;
pub use network_time::{
    TimeSyncChange, TimeSyncField, TimeSyncIssue, TimeSyncOutcome, TimeSyncStatus,
    read_time_sync_status,
};
mod hostname;
pub use hostname::{HostnameChange, HostnameIssue, HostnameState, read_hostname_state};
mod identity_probe;
pub(crate) mod timedated;

#[cfg(test)]
mod tests;

pub use identity_probe::{
    SystemIdentityInfo, build_set_hostname_invocation, build_set_ntp_invocation, parse_locale_conf,
    parse_os_release_pretty_name, parse_timedatectl_show_ntp, probe_system_identity,
    validate_rfc1123_hostname,
};
