//! Live Listening Port Inspector (`/proc/net/*` + `ss -H -tulpn` parser) & Unified Host
//! Firewall (`ufw` / `firewalld`) Rule Governance (`niridesk-sys`).
//!
//! - **What this module owns**: Thin facade joining:
//!   1. `listening`: `/proc/net/{tcp,tcp6,udp,udp6}` socket probe, `ss -H -tulpn` parser,
//!      IPv4/IPv6/mapped-loopback classifier, and Bidi/control-char process-name sanitizer.
//!   2. `rules_parse`: `ufw status numbered`, unprivileged `/etc/ufw/user{,6}.rules` `### tuple ###`,
//!      and `firewall-cmd --list-ports` parsers.
//!   3. `probe_and_polkit`: bounded `env_clear()` read-only probes, `fs_safe` bounded UFW reads,
//!      concurrent `firewalld` queries, and validated Polkit rule builders/appliers.
//!   4. `tests`: isolated unit tests for sanitization, bounded reads, and v4-mapped IPv6 checks.
//! - **Explicitly does NOT touch**: Package management (`catalog_store`, `repo_upgrade`), user
//!   accounts or greeter (`account_greeter`), NetworkManager DNS/WireGuard, or Studio UI panels.
//! - **Safety & fault-isolation boundaries**: Read-only probes NEVER spawn `pkexec`.

pub(super) mod environment;
mod listening;
mod probe_and_polkit;
mod rules_parse;
pub(super) mod switch;
mod transaction;
pub(super) mod ufw;

pub use niridesk_config::services::requires_firewall_review;
pub use probe_and_polkit::probe_firewall_view;
pub(crate) use switch::FirewallGate;
pub use switch::{FirewallField, FirewallPanel, FirewallReview, FirewallSwitch};
pub use transaction::{FirewallChange, FirewallIssue, FirewallScope, FirewallView};
#[cfg(test)]
mod tests;

pub use listening::{
    ListeningPortInfo, parse_ss_tulpn_output, probe_listening_ports, probe_listening_ports_in,
};
pub use probe_and_polkit::{
    apply_firewall_port_rule_via_polkit, build_apply_firewall_port_rule_args,
    build_delete_firewalld_port_rule_args, build_delete_ufw_rule_args,
    delete_firewalld_port_rule_via_polkit, delete_ufw_rule_via_polkit, probe_firewall_rules,
};
pub use rules_parse::{
    FirewallBackendKind, FirewallPortRule, FirewallRulesSnapshot, parse_firewalld_list_ports,
    parse_ufw_status_numbered, parse_ufw_user_rules,
};
