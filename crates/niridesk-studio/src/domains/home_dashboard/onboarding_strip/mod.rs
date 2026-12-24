//! Home Submodule Facade — Beginner Readiness Strip (`"home-onboarding"`).
//!
//! - `evaluators`: pure evaluators for all 5 first-boot setup checks, summary aggregation,
//!   status badge copy, and bootstrap tier suffix formatting.
//! - `card`: async off-thread probes, `GtkRevealer` auto-collapse, and `"home-onboarding"` UI.
//! - `tests`: evaluator and strict single-language (`ZhCn`/`EnUs`) copy unit tests.
//! - **Does NOT own**: hardware overview (`hero_overview.rs`), 7-layer audit (`auto_fixes/`),
//!   or direct config mutations (`navigate_to` is read-only navigation).

mod card;
mod evaluators;
#[cfg(test)]
mod tests;

pub(super) use card::build_onboarding_strip_card;
pub use evaluators::{
    OnboardingCheckId, OnboardingCheckItem, OnboardingCheckStatus, OnboardingSummary,
    checking_deprecated_packages_item, evaluate_aur_helper_check,
    evaluate_deprecated_packages_check, evaluate_fcitx5_check, evaluate_mirrorlist_check,
    evaluate_terminal_check, format_bootstrap_tier_suffix, summarize_onboarding,
};
