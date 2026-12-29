//! Sub-tab 2 (`"repo"`) — Safe System Upgrade, Live Arch Repo & AUR Package Search
//! (`"pkg-repo-search"`), Package Inventory (`"pkg-inventory"`), and reviewed
//! mirror revisions with opt-in HTTPS checks (`"pkg-mirrorlist"`).
//!
//! Coordinates `repo_search`, `repo_result_row`, `inventory_card`, `mirrorlist_helpers`,
//! and `mirrorlist_card`. Zero partial upgrades (`pacman -Sy <pkg>`) or blind `-Rns`.

mod inventory_card;
mod mirrorlist_card;
mod mirrorlist_helpers;
mod repo_result_row;
mod repo_search;

#[cfg(test)]
mod tests;

pub(in crate::domains::packages_security) use inventory_card::build_inventory_card;
pub(in crate::domains::packages_security) use repo_search::build_repo_search_card;
#[cfg(test)]
pub(in crate::domains::packages_security) use repo_search::{
    format_repo_search_summary, format_upgrade_result_banner,
};
