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
const TOTAL_CARDS: usize = performance_gaming::CARDS.len()
    + storage_services::CARDS.len()
    + packages_security::CARDS.len()
    + notifications_keybinds::CARDS.len()
    + configs_audit::CARDS.len()
    + wave_e_convergence::CARDS.len();

/// Manual field copy so `SYSTEM_DOMAIN_ARRAY` can be assembled in `const` context without
/// modifying `StaticCardSpec` derives in `model_and_search.rs`.
const fn copy_spec(spec: &StaticCardSpec) -> StaticCardSpec {
    StaticCardSpec {
        tab: spec.tab,
        card_id: spec.card_id,
        zh: spec.zh,
        en: spec.en,
        sub_zh: spec.sub_zh,
        sub_en: spec.sub_en,
        kw: spec.kw,
    }
}

/// Resolve the flattened `idx`-th card spec across [`GROUPS`] at compile time.
const fn card_at(mut idx: usize) -> StaticCardSpec {
    let mut group_idx = 0;
    while group_idx < GROUPS.len() {
        let group = GROUPS[group_idx];
        if idx < group.len() {
            return copy_spec(&group[idx]);
        }
        idx -= group.len();
        group_idx += 1;
    }
    panic!("SYSTEM_DOMAIN_CARDS index out of bounds");
}

// Length is type-checked against `TOTAL_CARDS`, so adding/removing a card in any submodule
// without updating this array fails immediately at compile time.
const SYSTEM_DOMAIN_ARRAY: [StaticCardSpec; TOTAL_CARDS] = [
    card_at(0),  card_at(1),  card_at(2),  card_at(3),  card_at(4),  card_at(5),
    card_at(6),  card_at(7),  card_at(8),  card_at(9),  card_at(10), card_at(11),
    card_at(12), card_at(13), card_at(14), card_at(15), card_at(16), card_at(17),
    card_at(18), card_at(19), card_at(20), card_at(21), card_at(22), card_at(23),
    card_at(24), card_at(25), card_at(26), card_at(27), card_at(28), card_at(29),
    card_at(30), card_at(31), card_at(32), card_at(33), card_at(34), card_at(35),
    card_at(36), card_at(37), card_at(38), card_at(39), card_at(40), card_at(41),
    card_at(42), card_at(43), card_at(44), card_at(45), card_at(46), card_at(47),
    card_at(48), card_at(49), card_at(50), card_at(51), card_at(52), card_at(53),
    card_at(54), card_at(55), card_at(56), card_at(57), card_at(58), card_at(59),
    card_at(60),
];

/// Flattened jump-bar card catalog for Domains 6–10 and Wave E convergence cards.
pub(super) const SYSTEM_DOMAIN_CARDS: &[StaticCardSpec] = &SYSTEM_DOMAIN_ARRAY;
