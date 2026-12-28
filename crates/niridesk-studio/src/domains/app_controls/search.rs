//! One search contract for Software and Gaming. Score the whole catalog before
//! paging, with deterministic name and desktop ID tie-breakers in both locales.
//! Search results have no authority to identify live windows or processes.

use crate::domains::score_search_match;
use niridesk_ipc::UiLocale;
use niridesk_sys::DesktopAppEntry;
use std::cmp::Reverse;

pub(crate) fn matching_apps<'a>(
    apps: &'a [DesktopAppEntry],
    query: &str,
    loc: UiLocale,
    include: impl Fn(&str) -> bool,
) -> Vec<&'a DesktopAppEntry> {
    let query = query.trim();
    let mut ranked = apps
        .iter()
        .filter(|app| include(&app.desktop_id))
        .filter_map(|app| {
            let score = if query.is_empty() {
                0
            } else {
                score_search_match(
                    query,
                    &[
                        &app.name_en,
                        app.name_zh.as_deref().unwrap_or(""),
                        &app.desktop_id,
                    ],
                    &[
                        app.generic_name.as_deref().unwrap_or(""),
                        app.comment_en.as_deref().unwrap_or(""),
                        app.comment_zh.as_deref().unwrap_or(""),
                        &app.exec_raw,
                        &app.keywords.join(" "),
                    ],
                )?
            };
            Some((
                (
                    Reverse(score),
                    app.localized_name(loc.as_code()).to_lowercase(),
                    &app.desktop_id,
                ),
                app,
            ))
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    ranked.into_iter().map(|(_, app)| app).collect()
}
