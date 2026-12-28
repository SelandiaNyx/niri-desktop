//! Universal Arch Linux AUR helper onboarding (`paru`/`yay`), regional HTTPS mirror presets,
//! lossless helper config patching, and AUR RPC v5 deprecated/orphaned package replacement engine.
//!
//! Safety invariant: never executes `pacman -Sy <pkg>` or `pacman -Rns`; offline mode degrades
//! gracefully to listing local foreign packages without network errors.

use std::time::Duration;

mod deprecated_rank;
mod deprecated_rpc;
mod deprecated_scoring;
mod foreign_inventory;
mod helper_conf;
mod helper_detect;
pub(crate) mod interactive;
mod recipe;
mod region_mirrors;

#[cfg(test)]
mod tests;

pub use deprecated_rank::{
    AurRpcPackageInfo, DeprecatedPackagesAuditReport, FlaggedPackageAuditItem,
    ForeignPackageHealthStatus, InstalledForeignPkg, PackageReplacementCandidate,
    aur_package_web_url, classify_foreign_package, normalize_package_stem,
    parse_aur_rpc_v5_results, parse_pacman_qm_output, url_encode_path_segment,
};
pub use deprecated_rpc::audit_foreign_packages_and_replacements;
pub use deprecated_scoring::{
    FlaggedPackageContext, rank_replacement_candidates, rank_replacement_candidates_with_context,
};
pub use foreign_inventory::{ForeignInventory, ForeignSelection, probe_foreign_inventory};
pub use helper_conf::{
    AurHelperPrefs, AurUrlPreset, curated_aur_url_presets, parse_paru_conf, parse_yay_config_json,
    patch_paru_conf, patch_yay_config_json, save_paru_conf, save_paru_conf_in,
    save_yay_config_json, save_yay_config_json_in, validate_aur_url,
};
pub use helper_detect::{
    AurEnvironmentStatus, AurHelperChoice, AurProbePaths, parse_pacman_conf_enabled_repos,
    probe_aur_environment, probe_aur_environment_in,
};
pub use interactive::{CommunityBuild, build_aur_package_command};
pub use recipe::{HelperRecipe, review_aur_helper};
pub use region_mirrors::{
    MirrorPresetUrl, MirrorRegionPreset, MirrorRegionPresetSpec, curated_mirror_region_presets,
    merge_mirror_preset_into_doc,
};

pub(super) const PACMAN_LOCAL_DB_PATH: &str = "/var/lib/pacman/local";
pub(super) const PACMAN_CONF_PATH: &str = "/etc/pacman.conf";
pub(super) const PARU_CONF_REL_PATH: &str = "paru/paru.conf";
pub(super) const YAY_CONFIG_REL_PATH: &str = "yay/config.json";
pub(super) const OFFICIAL_AUR_URL: &str = "https://aur.archlinux.org";
pub(super) const AUR_RPC_V5_BASE: &str = "https://aur.archlinux.org/rpc/v5";

pub(super) const AUR_INFO_BATCH_SIZE: usize = 80;
pub(super) const AUR_CURL_MAX_TIME_SECS: u64 = 8;
pub(super) const AUR_SUBPROCESS_GUARD_TIMEOUT: Duration = Duration::from_secs(12);
pub(super) const PACMAN_CMD_TIMEOUT: Duration = Duration::from_secs(6);
pub(super) const MAX_REPLACEMENT_AUDIT_PKGS: usize = 24;
pub(super) const MAX_AUDIT_CONCURRENCY: usize = 4;
pub(super) const MAX_REPLACEMENTS_PER_PKG: usize = 4;
pub(super) const MIN_NORMALIZED_STEM_LEN: usize = 2;

pub(super) const PACKAGE_VARIANT_SUFFIXES: &[&str] = &[
    "-latest-bin",
    "-appimage",
    "-electron",
    "-nightly",
    "-wayland",
    "-latest",
    "-stable",
    "-alpha",
    "-beta",
    "-bin",
    "-git",
    "-svn",
    "-pre",
    "-hg",
    "-rc",
];
