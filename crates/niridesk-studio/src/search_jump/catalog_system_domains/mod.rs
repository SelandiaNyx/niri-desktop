//! Static `Ctrl+K` jump-bar card specs for Domains 6–10 and Wave E convergence cards.
//!
//! - **What this module owns**: Thin facade re-exporting [`SYSTEM_DOMAIN_CARDS`] assembled in exact
//!   original display order from per-domain submodules:
//!   - `performance_gaming`: Domain 6 (`Performance & Gaming`)
//!   - `storage_services`: Domain 7 (`Storage & Services`)
//!   - `packages_security`: Domain 8 (`Packages & Security`)
//!   - `notifications_keybinds`: Domain 9 (`Notifications, Keybinds & Window Rules`)
//!   - `configs_audit`: Domain 10 (`Configs & System Audit`)
//!   - `wave_e_convergence`: Wave E All-in-One OS convergence cards
//! - **Does NOT own**: Fuzzy ranking (`model_and_search.rs`), Domains 1–5
//!   (`catalog_core_domains.rs`), or UI card scroll registration (`domains/mod.rs`).
//! - **Purity invariant**: Every `zh`/`en` title and subtitle string MUST pass
//!   `niridesk_design::validate_single_language_copy` for its respective locale.
//! - **Parity invariant**: Every `card_id` MUST match `DomainCoordinator::register_card_in_subtab`.

mod configs_audit;
mod notifications_keybinds;
mod packages_security;
mod performance_gaming;
mod storage_services;
mod wave_e_convergence;

#[cfg(test)]
mod tests;

use super::model_and_search::StaticCardSpec;
pub(super) use packages_security::LOGIN_KEYWORDS;

/// Ordered per-domain slices matching the original single-file catalog layout.
const GROUPS: [&[StaticCardSpec]; 6] = [
    performance_gaming::CARDS,
    storage_services::CARDS,
    packages_security::CARDS,
    notifications_keybinds::CARDS,
    configs_audit::CARDS,
    wave_e_convergence::CARDS,
];

/// Total number of system-domain jump card specs across all submodules.
const TOTAL_CARDS: usize = {
    let (mut index, mut count) = (0, 0);
    while index < GROUPS.len() {
        count += GROUPS[index].len();
        index += 1;
    }
    count
};

/// Resolve the flattened `idx`-th card spec across [`GROUPS`] at compile time.
const fn card_at(mut idx: usize) -> StaticCardSpec {
    let mut group_idx = 0;
    while group_idx < GROUPS.len() {
        let group = GROUPS[group_idx];
        if idx < group.len() {
            return group[idx];
        }
        idx -= group.len();
        group_idx += 1;
    }
    panic!("SYSTEM_DOMAIN_CARDS index out of bounds");
}

// Keep one ordered source for both size and contents. An independent
// expected-order test still detects missing, duplicate and reordered ids.
const SYSTEM_DOMAIN_ARRAY: [StaticCardSpec; TOTAL_CARDS] = {
    let mut out = [card_at(0); TOTAL_CARDS];
    let mut index = 1;
    while index < TOTAL_CARDS {
        out[index] = card_at(index);
        index += 1;
    }
    out
};

/// Flattened jump-bar card catalog for Domains 6–10 and Wave E convergence cards.
pub(super) const SYSTEM_DOMAIN_CARDS: &[StaticCardSpec] = &SYSTEM_DOMAIN_ARRAY;
