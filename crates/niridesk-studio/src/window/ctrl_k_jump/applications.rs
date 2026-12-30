//! Mix a few cached desktop names into Studio's local list. Keep card
//! requests above same-named launchers. Never add installed software to
//! the public action catalog, command palette, history or IPC payload.

use crate::runtime::applications::{AppPick, Library};
use crate::search_jump::{JumpAction, JumpItem, ScoredJumpItem};
use niridesk_ipc::UiLocale;
use std::rc::Rc;

#[derive(Clone)]
pub(super) enum Hit {
    Setting(JumpItem),
    Application(AppPick),
}

/// A complete command or the exact name of a settings card remains the
/// primary action, even if an installed application claims the same name.
/// Exact names may displace unrelated fuzzy matches such as “app” in “apply”.
fn keep_first(first: &ScoredJumpItem, query: &str, exact_app: bool) -> bool {
    let lower = query.to_lowercase();
    let item = &first.item;
    let tokens = lower.split_whitespace().count() as i64;
    let exact_label = [
        &item.title_zh,
        &item.title_en,
        &item.badge_zh,
        &item.badge_en,
    ]
    .iter()
    .any(|label| label.to_lowercase() == lower);
    match item.action {
        JumpAction::NavigateCard { .. } => {
            exact_label
                || item
                    .keywords
                    .split_whitespace()
                    .any(|word| word.to_lowercase() == lower)
                // A title substring scores 185 or more per token. Keep
                // established multi-word controls above same-named apps,
                // but let an exact app beat a stray subtitle match.
                || first.score >= (if exact_app { 170 } else { 140 }) * tokens + 25
        }
        JumpAction::InspectKeybind { .. } => exact_label,
        // An exact application match must not silently apply a theme.
        JumpAction::ApplyThemePreset { .. } => false,
    }
}

pub(super) fn combine(
    settings: Vec<ScoredJumpItem>,
    library: &Rc<Library>,
    query: &str,
    loc: UiLocale,
    limit: usize,
) -> Vec<Hit> {
    let apps = library.find_apps(query, loc);
    let mut rows = Vec::with_capacity(settings.len() + apps.len());
    let mut settings = settings.into_iter().peekable();
    if let Some(app) = apps.first()
        && settings
            .peek()
            .is_some_and(|first| keep_first(first, query, app.exact))
        && let Some(first) = settings.next()
    {
        rows.push(Hit::Setting(first.item));
    }
    rows.extend(apps.into_iter().map(Hit::Application));
    rows.extend(settings.map(|s| Hit::Setting(s.item)));
    rows.truncate(limit);
    rows
}
