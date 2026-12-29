//! The worker never rereads a whole preferences object and writes its own
//! variant. Both Shell and Studio use one schema, exact revision check,
//! transaction journal, and readback per file, preserving original text.

use super::{Edits, patch::File};
use niridesk_design::writers::publication::Publication;
use niridesk_sys::{AppearanceDocument, LanguageDocument, theme_publication};
use std::cell::OnceCell;
use std::{io, path::Path};

pub(super) const LIMIT: usize = 256 * 1024;

pub(super) fn persist(root: &Path, edits: Edits) -> io::Result<bool> {
    match edits.target {
        File::Language => {
            let (before, after) = edits.language_edit()?;
            LanguageDocument::open_in(root)?.set_locale(before, after)?;
        }
        File::Appearance => {
            let before = AppearanceDocument::open_in(root)?;
            let changes = edits.appearance_fields()?;
            let after = if let Some(revision) = edits.schedule {
                let [("color_mode", previous, next)] = changes.as_slice() else {
                    return Err(io::ErrorKind::InvalidInput.into());
                };
                before.compare_scheduled_color(revision, previous, next)?
            } else {
                before.compare_fields(&changes)?
            };
            // Publish only after a confirmed visual write, never during login,
            // an explicit reload, or a failed storage operation. A skipped
            // target cannot retroactively turn a saved desktop into a failure.
            let palette = OnceCell::new();
            let report = theme_publication::update_followers(
                &before,
                &after,
                |name, config, scale| {
                    palette
                        .get_or_init(|| publication(&after))
                        .as_ref()?
                        .render(name, config, scale)
                },
                Publication::known_generated,
            );
            return Ok(report.is_ok_and(|r| r.skipped == 0));
        }
    }
    Ok(true)
}

fn publication(source: &AppearanceDocument) -> Option<Publication> {
    let app = source.values();
    let projected = serde_json::from_value(serde_json::to_value(app).ok()?).ok()?;
    let (dark, light) = crate::state::resolve_theme_pair_from_appearance(&projected);
    Some(Publication {
        dark,
        light,
        is_dark: projected.is_dark(),
        flush_rail: app.rail_style == niridesk_ipc::RailStyle::UnifiedSpine,
        font_points: app.font_size,
    })
}
