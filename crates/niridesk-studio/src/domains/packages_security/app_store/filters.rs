//! Filtering, ranking, and single-language summary formatting helpers for `app_store`.
//!
//! # Responsibilities
//! - Filters `CuratedAppEntry` slices by optional category and ranks matches with
//!   `score_search_match`.
//! - Formats installed-count badges and filter summary labels cleanly in `zh_CN` / `en_US`.

use niridesk_ipc::UiLocale;
use niridesk_sys::{CuratedAppCategory, CuratedAppEntry};

use crate::domains::score_search_match;

pub(in crate::domains::packages_security) fn filter_curated_apps<'a>(
    entries: &'a [CuratedAppEntry],
    category: Option<CuratedAppCategory>,
    query: &str,
    loc: UiLocale,
) -> Vec<&'a CuratedAppEntry> {
    let trimmed = query.trim();
    let is_zh = loc.is_zh();
    let mut scored: Vec<(u32, usize, &'a CuratedAppEntry)> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| category.is_none_or(|c| entry.category == c))
        .filter_map(|(idx, entry)| {
            let primary_title = entry.title(is_zh);
            let score = score_search_match(
                trimmed,
                &[
                    primary_title,
                    &entry.package_name,
                    &entry.title_en,
                    &entry.title_zh,
                ],
                &[entry.desc(is_zh), &entry.desc_en, &entry.desc_zh],
            )?;
            Some((score, idx, entry))
        })
        .collect();

    if !trimmed.is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    }
    scored.into_iter().map(|(_, _, e)| e).collect()
}

pub(in crate::domains::packages_security) fn format_store_installed_badge(
    installed: usize,
    total: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("已装 {installed} / {total} 款"),
        UiLocale::EnUs => format!("{installed} / {total} Installed"),
    }
}

pub(in crate::domains::packages_security) fn format_store_filter_summary(
    shown: usize,
    total: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("当前展示 {shown} 款精选软件（目录共 {total} 款）"),
        UiLocale::EnUs => format!("Showing {shown} curated apps ({total} in catalog)"),
    }
}
