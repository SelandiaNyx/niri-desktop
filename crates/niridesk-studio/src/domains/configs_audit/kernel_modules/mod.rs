//! Domain 10 Sub-Tab 1 (`"kernel"`) — Kernel Tunables (`"kernel-tunables"`), Kernel Modules
//! Inspector / Drop-In Policy Governance (`"kernel-modules"`), and Isolated User Session
//! Environment Variables (`"configs-user-env"`).
//!
//! Coordinates `helpers`, `tunables_card`, `pacman_card`, `modules_card`, and `user_env_card`.

mod gate;
mod helpers;
mod modules_card;
mod pacman_card;
mod tunables_card;
mod user_env_card;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(in crate::domains::configs_audit) use helpers::{
    format_loaded_modules_badge, format_module_state_badge,
};
pub(in crate::domains::configs_audit) use modules_card::build_kernel_modules_card;
pub(in crate::domains::configs_audit) use pacman_card::build_pacman_card;
pub(in crate::domains::configs_audit) use tunables_card::build_kernel_tunables_card;
pub(in crate::domains::configs_audit) use user_env_card::build_user_env_card;
