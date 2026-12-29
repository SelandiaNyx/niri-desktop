//! Sub-tab 4 (`"firewall"`) — Host Firewall Toggle & Security Shield (`"pkg-security"`), plus
//! Live Listening Ports & Visual Firewall Port Rules Manager (`"pkg-ports-rules"`).
//!
//! - **Owns**:
//!   - `helpers.rs`: Port input validation, sorting, owner/exposure formatters, keyring summary.
//!   - `security_card/`: Card `"pkg-security"` (firewall toggle, Polkit, keyring, privacy shield).
//!   - `ports_card.rs`: Card `"pkg-ports-rules"` shell, listening ports renderer & add-rule wiring.
//!   - `ports_rules_refresh/`: Async ports/rules refresh closure and rule delete/render logic.
//! - **Does NOT own**: App store (`app_store.rs`), Arch repos (`repo_upgrade/`), or container
//!   engines (`containers.rs`).
//! - **Degradation**: Read-only probes never trigger `pkexec` or block the GTK main thread;
//!   gracefully degrades when `ss`, `ufw`, or `firewalld` are absent or inactive.

mod changes;
mod helpers;
mod ports_card;
mod ports_rules_refresh;
#[cfg(test)]
mod preview_tests;
mod security_card;

#[cfg(test)]
pub(in crate::domains::packages_security) use self::helpers::format_keyring_security_summary;
#[cfg(test)]
pub(in crate::domains::packages_security) use self::helpers::{
    FirewallPortInputError, FirewallRuleDeleteKind, classify_firewall_rule_delete,
    firewall_backend_badge_text, format_listening_endpoint, format_ports_exposure_badges,
    format_process_owner, parse_firewall_port_input, sort_listening_ports,
};
pub(in crate::domains::packages_security) use self::ports_card::build_ports_rules_card;
pub(in crate::domains::packages_security) use self::security_card::build_security_card;
