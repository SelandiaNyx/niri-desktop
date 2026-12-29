//! Bind the renderer to the confirmed document, never to a widget snapshot.
//! The worker re-resolves both polarities so a named light theme is never
//! generated from dark colors. Live scale is used only at explicit opt-in.

use super::Document;
use crate::runtime::ActiveThemeConfig;
use niridesk_design::writers::publication::Publication;
use niridesk_ipc::RailStyle;
use niridesk_sys::theme_publication::{self, Issue, Review, Selection};
use std::cell::OnceCell;

fn render(doc: &Document) -> Publication {
    let values = doc.values();
    let cfg = ActiveThemeConfig::from_files(&Default::default(), values, &Default::default(), 1.0);
    let (dark, light) = cfg.resolve_theme_pair();
    Publication {
        dark,
        light,
        is_dark: cfg.mode.is_dark(),
        flush_rail: cfg.rail_style == RailStyle::UnifiedSpine,
        font_points: values.font_size,
    }
}

pub(crate) fn inspect_publication(
    source: &Document,
    choice: &Selection,
    scale: f64,
) -> Result<Review, Issue> {
    let publication = render(source);
    choice.review(
        source,
        scale,
        |name, root, scale| publication.render(name, root, scale),
        Publication::known_generated,
    )
}

/// Fetch only the information needed for the grid. A missing appearance
/// document pauses existing subscriptions without marking manual files as
/// errors. The grid never retains raw file contents or a write capability.
pub(crate) fn inspect_subscriptions(
    doc: Option<&Document>,
) -> Vec<(theme_publication::App, Result<bool, Issue>)> {
    let palette = OnceCell::new();
    theme_publication::TARGETS
        .iter()
        .map(|&target| {
            let state = Selection::open(target).and_then(|choice| {
                choice
                    .review_following(
                        doc,
                        |name, root, scale| {
                            let source = doc?;
                            palette
                                .get_or_init(|| render(source))
                                .render(name, root, scale)
                        },
                        Publication::known_generated,
                    )
                    .map(|review| review.is_some())
            });
            (target.app(), state)
        })
        .collect()
}

pub(super) fn sync_followers(before: &Document, next: &Document) -> bool {
    let publication = OnceCell::new();
    theme_publication::update_followers(
        before,
        next,
        |name, root, scale| {
            publication
                .get_or_init(|| render(next))
                .render(name, root, scale)
        },
        Publication::known_generated,
    )
    .is_ok_and(|report| report.skipped == 0)
}

#[cfg(test)]
mod tests;
