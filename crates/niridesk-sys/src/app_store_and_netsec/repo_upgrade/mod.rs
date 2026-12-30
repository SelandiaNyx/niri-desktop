//! Live Arch Repository / AUR Search, Safe Polkit Package Install & Removal, and
//! Snapper-Backed Full System Upgrade (`niridesk-sys`).
//!
//! - **What this module owns**: Thin facade joining:
//!   1. `sanitize`: ANSI CSI/OSC stripping, whitespace-first Bidi/control-char sanitizer, bounded
//!      description appender, and UTF-8-safe multiline Polkit output tail clamping.
//!   2. `guard`: Strict Arch package-name and search-query validation (rejecting control, Bidi,
//!      leading `-`/`.`, overlong lists/terms), 38-package [`PROTECTED_CORE_PACKAGES`] removal
//!      guard, and validated search/`pkexec` argument builders with `--` end-of-options guards.
//!   3. `search`: Bounded `pacman -Ss` / `paru -Ss` / `yay -Ss` search runner (`env_clear()`,
//!      `6s` timeout, `1 MiB` pipe cap) and sanitized, entry-capped `parse_pacman_ss_output`.
//!   4. `polkit_ops` and `upgrade`: compatibility entry points and the only full
//!      system upgrade flow, including a mandatory snapshot when requested.
//!   5. `install`, `removal`, `cache` and `transaction`: read-only plans, exact recheck before Polkit.
//!   6. `tests`: Focused unit tests for query/package hardening, Bidi sanitization, and caps.
//! - **Explicitly does NOT touch**: Local `/var/lib/pacman/local` store probing (`catalog_store`),
//!   host firewall/ports (`firewall_ports`), user account/`greetd` (`account_greeter`), or
//!   `/etc/pacman.conf`.
//! - **Safety & fault-isolation boundaries**:
//!   - NEVER invokes Arch partial upgrades (`pacman -Sy <pkg>`): official installations always use
//!     `pacman -S --needed --noconfirm -- <pkgs...>` against existing local metadata.
//!   - NEVER invokes blind cascade removal (`pacman -Rns`): removals always use
//!     `pacman -R --noconfirm --` after rejecting all [`PROTECTED_CORE_PACKAGES`].
//!   - Degrades gracefully from `paru`/`yay` to `pacman` if an AUR helper is missing or offline,
//!     and stops protected upgrades if the root snapshot cannot be verified.

mod cache;
mod guard;
mod install;
mod polkit_ops;
mod removal;
mod sanitize;
mod search;
mod transaction;
mod upgrade;

#[cfg(test)]
mod tests;

pub use cache::{CacheCleanupPlan, preview_cache_cleanup};
pub use guard::{
    PROTECTED_CORE_PACKAGES, build_polkit_install_packages_args,
    build_polkit_snapper_pre_upgrade_args, build_polkit_system_upgrade_args,
    build_polkit_uninstall_packages_args, is_protected_core_package, validate_arch_package_name,
    validate_arch_search_query,
};
pub use install::{
    InstallPlan, InstallTarget, preview_package_install, preview_repository_install,
};
pub use polkit_ops::{
    PackageOpOutcome, install_official_packages_via_polkit, run_safe_system_upgrade_via_polkit,
    uninstall_packages_via_polkit,
};
pub use removal::{
    DesktopPackage, PackageLaunchers, RemovalPlan, RemovalScope, RemovalTarget,
    preview_package_removal, preview_replacement_removal, probe_desktop_package,
};
pub use search::{RepoSearchResult, parse_pacman_ss_output, search_arch_packages};
pub use transaction::PackageError;
pub use upgrade::{SystemUpgradePlan, UpgradeFailure, preview_system_upgrade};
