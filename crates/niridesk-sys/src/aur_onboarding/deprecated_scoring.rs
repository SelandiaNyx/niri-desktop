//! Version-aware replacement candidate scoring for flagged foreign (`pacman -Qm`) packages.
//!
//! - **What this file owns**:
//!   - [`FlaggedPackageContext`], [`rank_replacement_candidates_with_context`], and the
//!     backward-compatible [`rank_replacement_candidates`] wrapper.
//!   - Pure-Rust Arch `libalpm` version comparisons via
//!     [`crate::apps_and_store::omniray_dev::alpm_pkg_vercmp`] so `OutOfDate` packages never
//!     recommend downgrading to older AUR builds or unrelated companion packages.
//! - **Explicitly does NOT own**: HTTP/RPC I/O (`deprecated_rpc.rs`), JSON parsing or models
//!   (`deprecated_rank.rs`), or GTK UI widgets (`deprecated_migration/`).
//! - **Safety invariants**: Pure, allocation-bounded, zero `unsafe`, zero panics; non-finite
//!   AUR popularity values are normalized to `0.0` before scoring and sorting via `total_cmp`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::app_store_and_netsec::RepoSearchResult;
use crate::apps_and_store::omniray_dev::alpm_pkg_vercmp;
use super::MAX_REPLACEMENTS_PER_PKG;
use super::deprecated_rank::{
    AurRpcPackageInfo, ForeignPackageHealthStatus, PackageReplacementCandidate,
    dep_spec_matches_target, normalize_package_stem,
};

/// Context describing the flagged local/AUR package being evaluated for replacement candidates.
#[derive(Debug, Clone, Copy)]
pub struct FlaggedPackageContext<'a> {
    pub name: &'a str,
    pub stem: &'a str,
    pub status: &'a ForeignPackageHealthStatus,
    pub installed_version: &'a str,
    pub aur_version: Option<&'a str>,
    pub num_votes: u64,
}

/// Choose the newer non-empty version between the local installed version and upstream AUR record.
fn effective_current_version<'a>(installed: &'a str, aur: Option<&'a str>) -> &'a str {
    let inst = installed.trim();
    let up = aur.map(str::trim).filter(|v| !v.is_empty());
    match (inst.is_empty(), up) {
        (true, Some(u)) => u,
        (true, None) => "",
        (false, None) => inst,
        (false, Some(u)) => {
            if alpm_pkg_vercmp(u, inst) == Ordering::Greater {
                u
            } else {
                inst
            }
        }
    }
}

/// Compare candidate version against current effective version using exact `libalpm` semantics.
fn version_cmp(cand_ver: &str, cur_ver: &str) -> Option<Ordering> {
    let c = cand_ver.trim();
    let cur = cur_ver.trim();
    if c.is_empty() || cur.is_empty() {
        return None;
    }
    Some(alpm_pkg_vercmp(c, cur))
}

/// Pure scorer combining official `pacman -Ss` hits and AUR RPC v5 search results into the top 4
/// replacement candidates for a flagged foreign package, aware of health status and Arch EVR order.
///
/// Ranking priority:
/// 1. Official repository matches (`is_official == true`, never recommending older versions or
///    unrelated packages when the flagged package is merely `OutOfDate`),
/// 2. Healthy maintained AUR packages declaring `Replaces`/`Provides` or exact/matching stems
///    (requiring strictly newer `alpm_pkg_vercmp` for non-`Replaces` `OutOfDate` suggestions),
/// 3. Popularity, vote count, and version deltas as tie-breakers.
pub fn rank_replacement_candidates_with_context(
    ctx: &FlaggedPackageContext<'_>,
    official_hits: &[RepoSearchResult],
    aur_hits: &[AurRpcPackageInfo],
    installed_names: &HashSet<String>,
) -> Vec<PackageReplacementCandidate> {
    let flagged_lower = ctx.name.trim().to_ascii_lowercase();
    let stem_lower = ctx.stem.trim().to_ascii_lowercase();
    let stem_prefix = format!("{stem_lower}-");
    let is_out_of_date = matches!(ctx.status, ForeignPackageHealthStatus::OutOfDate { .. });
    let current_ver = effective_current_version(ctx.installed_version, ctx.aur_version);

    let mut by_name: HashMap<String, PackageReplacementCandidate> = HashMap::new();

    for hit in official_hits {
        if hit.is_aur {
            continue;
        }
        let name_lower = hit.name.to_ascii_lowercase();
        // Do NOT skip `name_lower == flagged_lower` for official repos: a foreign (`pacman -Qm`)
        // package promoted to `[extra]`/`[core]` shares the exact same name as its official target.
        let hit_stem = normalize_package_stem(&hit.name);
        let is_exact = name_lower == stem_lower;
        let is_matching = hit_stem == stem_lower;
        let is_same_software = is_exact || is_matching;
        let ver_ord = version_cmp(&hit.version, current_ver);

        if is_out_of_date && (!is_same_software || ver_ord == Some(Ordering::Less)) {
            continue;
        }

        let (match_bonus, reason_zh, reason_en) = if is_exact {
            (500, "官方源同名正统包", "Exact official repo package")
        } else if is_matching {
            (350, "官方源同源替代包", "Official repo matching stem")
        } else if name_lower.starts_with(&stem_prefix) || name_lower.contains(&stem_lower) {
            (120, "官方源相关软件包", "Related official package")
        } else {
            continue;
        };

        let ver_bonus = if is_same_software {
            match ver_ord {
                Some(Ordering::Greater) => 80,
                Some(Ordering::Equal) => 20,
                Some(Ordering::Less) => -120,
                None => 0,
            }
        } else {
            0
        };

        let is_installed = hit.installed || installed_names.contains(&hit.name);
        let score = 1000 + match_bonus + ver_bonus + if is_installed { 10 } else { 0 };
        let cand = PackageReplacementCandidate {
            repo: hit.repo.clone(),
            name: hit.name.clone(),
            version: hit.version.clone(),
            description: hit.description.clone(),
            maintainer: Some("Arch Official".to_string()),
            num_votes: 0,
            popularity: 0.0,
            is_official: true,
            is_installed,
            out_of_date: None,
            score,
            match_reason_zh: reason_zh.to_string(),
            match_reason_en: reason_en.to_string(),
        };
        by_name
            .entry(name_lower)
            .and_modify(|prev| {
                if cand.score > prev.score {
                    *prev = cand.clone();
                }
            })
            .or_insert(cand);
    }

    for info in aur_hits {
        let name_lower = info.name.to_ascii_lowercase();
        if name_lower == flagged_lower {
            continue;
        }
        // Keep official repo entry if the same name exists in both sources.
        if by_name.get(&name_lower).is_some_and(|c| c.is_official) {
            continue;
        }

        let declares_replaces = info
            .replaces
            .iter()
            .any(|r| dep_spec_matches_target(r, &flagged_lower) || dep_spec_matches_target(r, &stem_lower));
        let declares_provides = info
            .provides
            .iter()
            .any(|p| dep_spec_matches_target(p, &flagged_lower) || dep_spec_matches_target(p, &stem_lower));

        // Skip orphaned AUR packages unless they explicitly declare `Replaces` for this package.
        if info.maintainer.is_none() && !declares_replaces {
            continue;
        }

        let info_stem = normalize_package_stem(&info.name);
        let exact_stem = name_lower == stem_lower;
        let matching_stem = info_stem == stem_lower;
        let prefix_match = name_lower.starts_with(&stem_prefix);
        let is_same_software = declares_replaces || declares_provides || exact_stem || matching_stem;

        if !is_same_software && !prefix_match {
            continue;
        }

        let safe_popularity = if info.popularity.is_finite() {
            info.popularity
        } else {
            0.0
        };
        let ver_ord = version_cmp(&info.version, current_ver);

        if is_out_of_date {
            // Do not recommend unrelated companion tools, other flagged-old packages, or
            // downgrades for an actively maintained package merely waiting on an upstream bump.
            if !is_same_software || info.out_of_date.is_some() {
                continue;
            }
            if declares_replaces {
                if ver_ord == Some(Ordering::Less) {
                    continue;
                }
            } else if ver_ord != Some(Ordering::Greater) {
                continue;
            }
        } else if ver_ord == Some(Ordering::Less)
            && !declares_replaces
            && !declares_provides
            && info.num_votes == 0
            && safe_popularity <= 0.0
        {
            // Never suggest a zero-vote, zero-popularity downgrade even for dropped/orphaned pkgs.
            continue;
        }

        let health_base = if info.maintainer.is_none() {
            -200
        } else if info.out_of_date.is_some() {
            160
        } else {
            400
        };

        let mut bonus = 0_i64;
        let (reason_zh, reason_en) = if declares_replaces {
            bonus += 320;
            ("声明替代该包 (Replaces)", "Declares replaces match")
        } else if declares_provides {
            bonus += 220;
            ("声明提供该包 (Provides)", "Declares provides match")
        } else if exact_stem {
            bonus += 280;
            ("AUR 同名维护包", "Maintained AUR exact stem")
        } else if matching_stem {
            bonus += 200;
            ("AUR 同源维护替代", "Maintained AUR matching stem")
        } else {
            bonus += 40;
            ("AUR 相关维护包", "Related maintained AUR package")
        };

        // Reward exact/matching stem even when `Replaces`/`Provides` also matched.
        if declares_replaces || declares_provides {
            if exact_stem {
                bonus += 100;
            } else if matching_stem {
                bonus += 60;
            }
        }

        // Apply version ordering bonus/penalty only when the candidate represents the same app
        // so unrelated companion tools with different version schemes are never inflated.
        let ver_bonus = if is_same_software {
            match ver_ord {
                Some(Ordering::Greater) => 120,
                Some(Ordering::Equal) => 40,
                Some(Ordering::Less) => -260,
                None => 0,
            }
        } else {
            0
        };

        let popularity_bonus = (safe_popularity.clamp(0.0, 20.0) * 5.0).round() as i64;
        let votes_bonus = (info.num_votes.min(500) as i64) / 10;
        let is_installed = installed_names.contains(&info.name);
        let score = health_base
            + bonus
            + ver_bonus
            + popularity_bonus
            + votes_bonus
            + if is_installed { 10 } else { 0 };

        let cand = PackageReplacementCandidate {
            repo: "aur".to_string(),
            name: info.name.clone(),
            version: info.version.clone(),
            description: info.description.clone(),
            maintainer: info.maintainer.clone(),
            num_votes: info.num_votes,
            popularity: safe_popularity,
            is_official: false,
            is_installed,
            out_of_date: info.out_of_date,
            score,
            match_reason_zh: reason_zh.to_string(),
            match_reason_en: reason_en.to_string(),
        };

        by_name
            .entry(name_lower)
            .and_modify(|prev| {
                if cand.score > prev.score {
                    *prev = cand.clone();
                }
            })
            .or_insert(cand);
    }

    let mut ranked: Vec<PackageReplacementCandidate> = by_name.into_values().collect();
    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.is_official.cmp(&a.is_official))
            .then_with(|| b.popularity.total_cmp(&a.popularity))
            .then_with(|| b.num_votes.cmp(&a.num_votes))
            .then_with(|| a.name.cmp(&b.name))
    });
    ranked.truncate(MAX_REPLACEMENTS_PER_PKG);
    ranked
}

/// Backward-compatible wrapper assuming a dropped package without version metadata.
pub fn rank_replacement_candidates(
    flagged_name: &str,
    flagged_stem: &str,
    official_hits: &[RepoSearchResult],
    aur_hits: &[AurRpcPackageInfo],
    installed_names: &HashSet<String>,
) -> Vec<PackageReplacementCandidate> {
    let ctx = FlaggedPackageContext {
        name: flagged_name,
        stem: flagged_stem,
        status: &ForeignPackageHealthStatus::RemovedFromAur,
        installed_version: "",
        aur_version: None,
        num_votes: 0,
    };
    rank_replacement_candidates_with_context(&ctx, official_hits, aur_hits, installed_names)
}
