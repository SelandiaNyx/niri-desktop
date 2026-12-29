//! Shared display identities. State is read by the domain panels. Mutations
//! require a reviewed firewall or container service plan, never a unit string
//! and a cached boolean. No command or privileged utility is run here.

#[cfg(test)]
mod tests;
pub use niridesk_config::firewall::Backend as HostFirewallBackend;
pub use niridesk_config::services::container::UNITS as ALLOWED_CONTAINER_RUNTIME_UNITS;
