//! Single-field review for the font and accessibility cards. File choices,
//! receipts and locks use the existing theme publication service for GTK
//! and the raw editor for Niri. No paths or free-form snippets from GTK.

mod kdl;
#[cfg(test)]
mod leaf_tests;
#[cfg(test)]
mod tests;

use super::{Issue, Review, Roots, Selection, TARGETS, Target, patch, review::Origin};
use crate::desktop_appearance::{
    format_gtk_font_name, split_gtk_font_name, validate_cursor_size, validate_theme_id,
};
use crate::system_ops::{
    ConfigFilesManager, SystemOpsError,
    kdl_and_prefs::reviewed::{self, Leaf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopFile {
    Gtk3,
    Gtk4,
    Niri,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopField {
    Font,
    Icons,
    Cursor,
    Size,
    Animations,
}

#[derive(Clone, Copy)]
enum Endpoint {
    Gtk(Target),
    Niri(Leaf),
}

impl DesktopField {
    fn target(self, file: DesktopFile) -> Result<Endpoint, Issue> {
        let name = match file {
            DesktopFile::Gtk3 => "gtk-3.0/settings.ini",
            DesktopFile::Gtk4 => "gtk-4.0/settings.ini",
            DesktopFile::Niri => {
                return match self {
                    Self::Cursor | Self::Size => Ok(Endpoint::Niri(Leaf::Input)),
                    Self::Animations => Ok(Endpoint::Niri(Leaf::Desktop)),
                    _ => Err(Issue::Custom),
                };
            }
        };
        TARGETS
            .iter()
            .copied()
            .find(|t| t.relative() == name)
            .map(Endpoint::Gtk)
            .ok_or(Issue::UnsafeFile)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Font => "gtk-font-name",
            Self::Icons => "gtk-icon-theme-name",
            Self::Cursor => "gtk-cursor-theme-name",
            Self::Size => "gtk-cursor-theme-size",
            Self::Animations => "gtk-enable-animations",
        }
    }

    /// Only canonical, single-line values flow into the INI renderer. Never
    /// sanitize a line break out of input and silently accept a different ID.
    fn check(self, value: &str) -> Result<(), Issue> {
        patch::safe(value)?;
        let valid = match self {
            Self::Font => {
                let (family, size) = split_gtk_font_name(value);
                size.and_then(|pt| format_gtk_font_name(&family, pt).ok())
                    .as_deref()
                    == Some(value)
            }
            Self::Icons | Self::Cursor => validate_theme_id(value).is_ok_and(|v| v == value),
            Self::Size => value
                .parse()
                .ok()
                .and_then(|v| validate_cursor_size(v).ok())
                .is_some_and(|v| v.to_string() == value),
            Self::Animations => matches!(value, "0" | "1"),
        };
        if !valid || value.contains(['#', '\n', '\r', '\t']) {
            return Err(Issue::InvalidTheme);
        }
        Ok(())
    }

    fn read(self, target: Endpoint, text: Option<&str>) -> Result<Option<String>, Issue> {
        let src = text.unwrap_or_default();
        patch::safe(src)?;
        if matches!(target, Endpoint::Niri(_)) {
            return kdl::read(self, src);
        }
        // The merger separately rejects ambiguous sections, duplicate or
        // aliased keys. Only show the exact property, never a whole line of
        // unrelated private settings from a densely formatted document.
        let mut settings = false;
        for line in src.lines().map(str::trim) {
            if line.starts_with('[') {
                settings = line == "[Settings]";
            } else if settings
                && let Some((name, value)) = line.split_once('=')
                && name.trim() == self.key()
            {
                let value = value.trim();
                if value.len() > 512 || value.contains(['\\', '\t']) {
                    return Err(Issue::Custom);
                }
                let canonical = match (self, value) {
                    (Self::Animations, "true") => "1",
                    (Self::Animations, "false") => "0",
                    _ => value,
                };
                return Ok(Some(canonical.to_owned()));
            }
        }
        Ok(None)
    }

    fn compose(self, target: Endpoint, text: Option<&str>, value: &str) -> Result<String, Issue> {
        self.check(value)?;
        let next = if matches!(target, Endpoint::Niri(_)) {
            let text = text.unwrap_or_default();
            patch::safe(text)?;
            kdl::edit(self, text, value)?
        } else {
            let asset = format!("[Settings]\n{}={value}\n", self.key());
            let Endpoint::Gtk(target) = target else {
                return Err(Issue::UnsafeFile);
            };
            patch::compose(target, text, &asset, false, |_| false)?
        };
        patch::safe(&next)?;
        if self.read(target, Some(&next))?.as_deref() != Some(value) {
            return Err(Issue::Custom);
        }
        Ok(next)
    }
}

enum Bound {
    Gtk(Box<Review>),
    Niri(Box<reviewed::Edit>),
}

fn issue(error: SystemOpsError) -> Issue {
    match error {
        SystemOpsError::Io(e) => e.into(),
        SystemOpsError::Validation(_) | SystemOpsError::Niri(_) => Issue::InvalidTheme,
        SystemOpsError::PermissionDenied(_) => Issue::UnsafeFile,
        _ => Issue::Unverified,
    }
}

/// The selected file, receipt and displayed values cannot be replaced at
/// confirmation time. A caller cannot switch a one-time save to a subscription.
pub struct FileReview {
    bound: Bound,
    relative: &'static str,
    undo: bool,
    prior: Option<String>,
    result: Option<String>,
    removes: bool,
    creates: bool,
}

impl FileReview {
    pub fn prepare(
        manager: &ConfigFilesManager,
        file: DesktopFile,
        field: DesktopField,
        value: &str,
    ) -> Result<Self, Issue> {
        Self::open(manager, file, field, Some(value))?.ok_or(Issue::Changed)
    }

    /// A missing resource in the latest catalog must not hide a verified
    /// undo. None means there is no exact receipt for this specific action.
    pub fn recovery(
        manager: &ConfigFilesManager,
        file: DesktopFile,
        field: DesktopField,
    ) -> Result<Option<Self>, Issue> {
        Self::open(manager, file, field, None)
    }

    fn open(
        manager: &ConfigFilesManager,
        file: DesktopFile,
        field: DesktopField,
        value: Option<&str>,
    ) -> Result<Option<Self>, Issue> {
        let target = field.target(file)?;
        let Endpoint::Niri(leaf) = target else {
            return Self::inspect(&Roots::current()?, file, field, value);
        };
        let doc = reviewed::Document::open(manager, leaf).map_err(issue)?;
        let current = doc.text();
        let prior = field.read(target, current)?;
        let creates = current.is_none() && value.is_some();
        let (result, proposal, removes) = if let Some(value) = value {
            let text = field.compose(target, current, value)?;
            (Some(value.to_owned()), Some(text), false)
        } else {
            let Some(original) = doc.undo_text() else {
                return Ok(None);
            };
            // Raw file edits can own the latest receipt. Prove by exact
            // replay that the inverse cannot silently affect any other key.
            let Some(actual) = &prior else {
                return Ok(None);
            };
            if field.compose(target, original, actual).as_deref().ok() != current {
                return Ok(None);
            }
            (field.read(target, original)?, None, original.is_none())
        };
        Ok(Some(Self {
            bound: Bound::Niri(Box::new(doc.proposed(proposal))),
            relative: leaf.relative(),
            undo: value.is_none(),
            prior,
            result,
            removes,
            creates,
        }))
    }

    fn inspect(
        roots: &Roots,
        file: DesktopFile,
        field: DesktopField,
        value: Option<&str>,
    ) -> Result<Option<Self>, Issue> {
        let endpoint = field.target(file)?;
        let Endpoint::Gtk(target) = endpoint else {
            return Err(Issue::UnsafeFile);
        };
        let mut review = Selection::open_in(roots, target)?.recovery()?;
        let current = review.current.text()?;
        let prior = field.read(endpoint, current)?;
        let result = if let Some(value) = value {
            let next = field.compose(endpoint, current, value)?;
            review.source = Origin::GtkField;
            review.proposed = Ok(next);
            Some(value.to_owned())
        } else {
            let (Some(receipt), Some(actual)) = (&review.receipt, &prior) else {
                return Ok(None);
            };
            if review.follows()
                || field
                    .compose(endpoint, receipt.original(), actual)
                    .as_deref()
                    .ok()
                    != current
            {
                return Ok(None);
            }
            field.read(endpoint, receipt.original())?
        };
        let undo = value.is_none();
        Ok(Some(Self {
            removes: undo && review.undo_removes_file(),
            creates: !undo && !review.exists(),
            relative: target.relative(),
            bound: Bound::Gtk(Box::new(review)),
            undo,
            prior,
            result,
        }))
    }

    pub fn relative(&self) -> &'static str {
        self.relative
    }
    pub fn linked_path(&self) -> Option<&std::path::Path> {
        match &self.bound {
            Bound::Gtk(_) => None,
            Bound::Niri(edit) => edit.doc.linked(),
        }
    }
    pub fn stops_following(&self) -> bool {
        matches!(&self.bound,Bound::Gtk(review) if review.follows())
    }
    pub fn removes_file(&self) -> bool {
        self.removes
    }
    pub fn creates_file(&self) -> bool {
        self.creates && self.changed()
    }
    pub fn prior(&self) -> Option<&str> {
        self.prior.as_deref()
    }
    pub fn result(&self) -> Option<&str> {
        self.result.as_deref()
    }
    pub fn changed(&self) -> bool {
        self.undo || self.prior != self.result
    }

    /// Validate the entire active include graph before displaying a save
    /// button. The document manager repeats this against the same revision.
    pub async fn validate(&self) -> Result<(), Issue> {
        if let Bound::Niri(edit) = &self.bound
            && self.changed()
        {
            edit.validate().await.map_err(issue)?;
        }
        Ok(())
    }

    pub async fn commit(self) -> Result<(), Issue> {
        if !self.changed() {
            return Err(Issue::Changed);
        }
        match self.bound {
            Bound::Gtk(review) => tokio::task::spawn_blocking(move || {
                if self.undo {
                    review.undo()
                } else {
                    review.apply(false)
                }
            })
            .await
            .map_err(|_| Issue::Unverified)?,
            Bound::Niri(edit) => edit.apply().await.map(drop).map_err(issue),
        }
    }
}
