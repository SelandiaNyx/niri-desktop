//! Per-file theme publication for Studio and the desktop preference worker.
//! Rendering stays in the design library. Only fixed paths from the target
//! table are reachable. Reading a review never creates folders or opt-ins.
//! No application signals. Require new consent after external changes.
//! Run these functions on storage workers only.

mod commit;
mod deployment;
mod files;
mod legacy;
mod objects;
mod patch;
mod review;
mod selection;
mod targets;
#[cfg(test)]
mod tests;

use crate::AppearanceDocument;
use files::Roots;
use std::{io, path::Path};

pub use objects::{DesktopField, DesktopFile, FileReview};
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

impl Selection {
    /// Review at the saved output scale. A read-only summary and a real
    /// update should agree even after moving Studio to another display.
    /// Manual targets return immediately without reading the selected file.
    pub fn review_following(
        &self,
        source: Option<&AppearanceDocument>,
        render: impl Fn(&str, &Path, f64) -> Option<String>,
        known: impl Fn(&str, &Path, f64, &str) -> bool,
    ) -> Result<Option<Review>, Issue> {
        if !self.follows() {
            return Ok(None);
        }
        let scale = self
            .record
            .as_ref()
            .map_or(1.0, |r| f64::from_bits(r.scale));
        let review = self.review(source.ok_or(Issue::InvalidTheme)?, scale, render, known)?;
        if review.paused() {
            return Err(review.blocked().unwrap_or(Issue::Changed));
        }
        Ok(Some(review))
    }
}

fn follow_in(
    roots: &Roots,
    source: &AppearanceDocument,
    render: &impl Fn(&str, &Path, f64) -> Option<String>,
    known: &impl Fn(&str, &Path, f64, &str) -> bool,
) -> Result<Report, Issue> {
    let mut report = Report::default();
    for &target in TARGETS {
        // This loop stays ordered. The next selector must observe any
        // palette installed earlier in this same sweep.
        let outcome = Selection::open_in(roots, target).and_then(|s| {
            let Some(review) = s.review_following(Some(source), render, known)? else {
                return Ok(false);
            };
            if !review.changed() {
                return Ok(false);
            }
            review.commit(s.mode(), false)?;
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
