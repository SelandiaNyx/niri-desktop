//! Per-file theme publication for Studio and the desktop preference worker.
//! Rendering stays in the design library. Only fixed paths from the target
//! table are reachable. Reading a review never creates folders or opt-ins.
//! No application signals. Require new consent after external changes.
//! Run these functions on storage workers only.

mod commit;
mod deployment;
mod files;
mod legacy;
mod patch;
mod review;
mod selection;
mod targets;
#[cfg(test)]
mod tests;

use crate::AppearanceDocument;
use files::Roots;
use selection::Mode;
use std::{io, path::Path};

pub use review::Review;
pub use selection::Selection;
pub use targets::{App, Location, TARGETS, Target};

const LIMIT: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    LinkedNiri,
    UnsafeFile,
    UnsafeRecord,
    InvalidTheme,
    MissingAsset,
    Custom,
    Changed,
    Busy,
    Unverified,
}
impl From<io::Error> for Issue {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::AlreadyExists => Self::Changed,
            io::ErrorKind::WouldBlock => Self::Busy,
            io::ErrorKind::PermissionDenied
            | io::ErrorKind::InvalidInput
            | io::ErrorKind::NotFound
            | io::ErrorKind::InvalidData
            | io::ErrorKind::FileTooLarge => Self::UnsafeFile,
            _ => Self::Unverified,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Report {
    pub updated: usize,
    pub skipped: usize,
}

/// No target reads for non-subscribers. The terminal compatibility check
/// requires an explicit preference before inspecting its fixed imports.
pub fn update_followers(
    previous: &AppearanceDocument,
    source: &AppearanceDocument,
    render: impl Fn(&str, &Path, f64) -> Option<String>,
    known: impl Fn(&str, &Path, f64, &str) -> bool,
) -> Result<Report, Issue> {
    let roots = Roots::current()?;
    // Never publish for a preview root, audio change, equal write or unrelated
    // geometry setting. Rail style is used by the Niri layer template.
    if !previous.belongs_to(&roots.state) || !source.belongs_to(&roots.state) {
        return Ok(Report::default());
    }
    let mut prior = previous.values().clone();
    let now = source.values();
    prior.audio_overamp = now.audio_overamp;
    prior.rail_edge = now.rail_edge;
    prior.rail_show_telemetry = now.rail_show_telemetry;
    prior.stage_ui_residence.clone_from(&now.stage_ui_residence);
    prior.ui_gtk_renderer.clone_from(&now.ui_gtk_renderer);
    if &prior == now {
        return Ok(Report::default());
    }
    follow_in(&roots, source, &render, &known)
}

fn follow_in(
    roots: &Roots,
    source: &AppearanceDocument,
    render: &impl Fn(&str, &Path, f64) -> Option<String>,
    known: &impl Fn(&str, &Path, f64, &str) -> bool,
) -> Result<Report, Issue> {
    let mut report = Report::default();
    for &target in TARGETS {
        let selection = match Selection::open_in(roots, target) {
            Ok(s) if s.follows() => s,
            Ok(_) => continue,
            Err(_) => {
                report.skipped += 1;
                continue;
            }
        };
        let scale = selection
            .record
            .as_ref()
            .map_or(1.0, |r| f64::from_bits(r.scale));
        let mode = selection.mode();
        let outcome = selection
            .review(source, scale, render, known)
            .and_then(|review| {
                if let Some(error) = review.blocked() {
                    return Err(error);
                }
                // A preexisting subscription pauses on *any* intervening edit.
                // Never create a missing file automatically, including the first
                // legacy terminal update.
                if (!review.tracked
                    && (mode != Mode::Terminal
                        || selection.record.is_some()
                        || review.linked_path().is_some()))
                    || review
                        .current
                        .image
                        .as_ref()
                        .is_none_or(|s| s.data.is_empty())
                {
                    return Err(Issue::Changed);
                }
                if !review.changed() {
                    return Ok(false);
                }
                review.commit(mode, false)?;
                Ok(true)
            });
        match outcome {
            Ok(true) => report.updated += 1,
            Ok(false) => {}
            Err(_) => report.skipped += 1,
        }
    }
    Ok(report)
}
