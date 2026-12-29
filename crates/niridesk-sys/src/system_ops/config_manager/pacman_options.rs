//! Structured access to Color and ParallelDownloads only. No package tool,
//! service activation or I/O on GTK. The raw editor and this card share the
//! same immutable ConfigDocument, validation, authorization and inverse.
//! Never send an arbitrary Server, hook or credential to the settings panel.

use std::sync::Arc;

use super::{ConfigDocument, ConfigFilesManager, SystemOpsError, path_guard::denied};
pub use niridesk_config::pacman::options::{DEFAULT_DOWNLOADS, Issue, MAX_DOWNLOADS, Values};
use niridesk_config::{
    SystemTarget,
    pacman::{SourceIssue, options},
};

const TARGET: SystemTarget = SystemTarget::PacmanOptions;
const PREVIEW_ROWS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub values: Values,
    pub explicit_downloads: bool,
    pub uses_mirrorlist: bool,
}

/// A failed or ambiguous read never produces a manufactured switch state or
/// download count. Only a proven absence in a known file uses the default.
#[derive(Clone)]
pub struct Workspace(Arc<Baseline>);
struct Baseline {
    manager: ConfigFilesManager,
    file: ConfigDocument,
    status: Result<Status, Issue>,
    preview: Vec<String>,
    partial: bool,
}

impl Workspace {
    pub fn open() -> Result<Self, Issue> {
        Self::open_in(ConfigFilesManager::from_default_paths())
    }
    pub fn open_in(manager: ConfigFilesManager) -> Result<Self, Issue> {
        let file = manager.open_document(TARGET.id()).map_err(|e| match e {
            SystemOpsError::PermissionDenied(code) if code == "package-private-fields" => {
                Issue::PrivateFields
            }
            _ => Issue::UnsafeFile,
        })?;
        Ok(Self::from_file(manager, file))
    }
    fn from_file(manager: ConfigFilesManager, file: ConfigDocument) -> Self {
        let status = match &file.0.package_source {
            Some(Ok(source)) if file.entry().requires_polkit && !file.entry().read_only => {
                options::parse(file.text()).map(|config| Status {
                    values: config.values(),
                    explicit_downloads: config.explicit_downloads(),
                    uses_mirrorlist: source.has_peer(),
                })
            }
            Some(Err(SourceIssue::Options(issue))) => Err(*issue),
            _ => Err(Issue::UnsafeFile),
        };
        let (preview, partial) = visible_lines(file.text());
        Self(Arc::new(Baseline {
            manager,
            file,
            status,
            preview,
            partial,
        }))
    }
    pub fn status(&self) -> Result<Status, Issue> {
        self.0.status
    }
    /// Only recognized local rows, even for an unsupported configuration.
    /// These are file contents and must never be presented as effective values.
    pub fn preview(&self) -> &[String] {
        &self.0.preview
    }
    pub fn preview_is_partial(&self) -> bool {
        self.0.partial
    }
    pub fn can_undo(&self) -> bool {
        self.status().is_ok() && self.0.file.can_undo()
    }

    pub async fn review(&self, desired: Values) -> Result<Review, SystemOpsError> {
        let before = self.status().map_err(|_| denied())?;
        if before.values == desired {
            return Err(SystemOpsError::Validation(
                "package-options-unchanged".into(),
            ));
        }
        let file = &self.0.file;
        let proposed = options::parse(file.text())
            .and_then(|cfg| cfg.render(desired))
            .map_err(|_| SystemOpsError::Validation("package-options-invalid".into()))?;
        self.0.manager.validate_document(file, &proposed).await?;
        self.reviewed(&proposed, false)
    }

    pub async fn review_undo(&self) -> Result<Review, SystemOpsError> {
        if !self.can_undo() {
            return Err(denied());
        }
        let file = &self.0.file;
        let proposed = file.undo_text().flatten().ok_or_else(denied)?;
        self.0.manager.validate_undo_document(file).await?;
        self.reviewed(proposed, true)
    }

    fn reviewed(&self, proposed: &str, undo: bool) -> Result<Review, SystemOpsError> {
        let diff = changed_lines(self.0.file.text(), proposed)?;
        let desired = options::parse(proposed).map_err(|_| denied())?.values();
        Ok(Review(Arc::new(Approved {
            origin: self.clone(),
            proposed: proposed.to_owned(),
            undo,
            diff,
            desired,
        })))
    }
}

/// A confirmed operation consumes exactly this reviewed proposal. No mutable
/// form state, filename, URI or independently supplied inverse is accepted.
#[derive(Clone)]
pub struct Review(Arc<Approved>);
struct Approved {
    origin: Workspace,
    proposed: String,
    undo: bool,
    diff: String,
    desired: Values,
}

impl Review {
    pub fn diff(&self) -> &str {
        &self.0.diff
    }
    pub fn desired(&self) -> Values {
        self.0.desired
    }
    pub fn is_undo(&self) -> bool {
        self.0.undo
    }
    pub async fn apply(self) -> Result<Workspace, SystemOpsError> {
        let baseline = &self.0.origin.0;
        let manager = &baseline.manager;
        let after = if self.0.undo {
            manager.undo_document(&baseline.file).await?
        } else {
            manager
                .save_document(&baseline.file, &self.0.proposed)
                .await?
        };
        let mismatch = || SystemOpsError::CommandFailed("config-readback-failed".into());
        if after.text() != self.0.proposed {
            return Err(mismatch());
        }
        let refreshed = Workspace::from_file(manager.clone(), after);
        if !refreshed.status().is_ok_and(|s| s.values == self.0.desired) {
            return Err(mismatch());
        }
        Ok(refreshed)
    }
}

// This allowlist is strictly for displaying safe lines. It is not a second
// options parser. Only niridesk-config can decide whether an edit is legal.
fn visible_control(raw: &str) -> bool {
    let text = raw.trim_matches([' ', '\t']);
    let text = text
        .strip_prefix('#')
        .unwrap_or(text)
        .trim_matches([' ', '\t']);
    text == "Color"
        || text.split_once('=').is_some_and(|(key, value)| {
            let token = value.trim_matches([' ', '\t']);
            key.trim_matches([' ', '\t']) == "ParallelDownloads"
                && (1..=10).contains(&token.len())
                && token.bytes().all(|b| b.is_ascii_digit())
        })
}

fn visible_lines(text: &str) -> (Vec<String>, bool) {
    let mut preview = Vec::new();
    let mut active = false;
    for (index, row) in text.lines().enumerate() {
        let trimmed = row.trim_matches([' ', '\t']);
        if trimmed.starts_with('[') {
            active = trimmed == "[options]";
            continue;
        }
        if !active || !visible_control(row) {
            continue;
        }
        if preview.len() == PREVIEW_ROWS {
            return (preview, true);
        }
        // Never expand untrusted spacing from an otherwise unsupported file.
        let value = trimmed
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        preview.push(format!("{}  {value}", index + 1));
    }
    (preview, false)
}

/// The shared policy only inserts after [options] and otherwise changes
/// whole control lines in place. Skip exactly those insertions when aligning
/// the files. Never show surrounding lines or produce a lossy truncated diff.
fn changed_lines(before: &str, after: &str) -> Result<String, SystemOpsError> {
    let mut left = before.lines().enumerate();
    let mut right = after.lines().enumerate();
    let old = before.lines().count();
    let new = after.lines().count();
    if old.abs_diff(new) > 2 {
        return Err(denied());
    }
    let mut output = String::new();
    let push =
        |out: &mut String, symbol: char, (i, line): (usize, &str)| -> Result<(), SystemOpsError> {
            if !visible_control(line) {
                return Err(denied());
            }
            out.push_str(&format!("{symbol} {}  {line}\n", i + 1));
            Ok(())
        };
    loop {
        let (a, b) = match (left.next(), right.next()) {
            (Some(a), Some(b)) => (a, b),
            (None, None) => break,
            _ => return Err(denied()),
        };
        if a.1 != b.1 {
            push(&mut output, '-', a)?;
            push(&mut output, '+', b)?;
        } else if a.1.trim_matches([' ', '\t']) == "[options]" {
            for _ in new..old {
                push(&mut output, '-', left.next().ok_or_else(denied)?)?
            }
            for _ in old..new {
                push(&mut output, '+', right.next().ok_or_else(denied)?)?
            }
        }
    }
    if output.is_empty() {
        return Err(denied());
    }
    Ok(output)
}

#[cfg(test)]
mod tests;
