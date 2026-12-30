//! Observe one fixed file. Use the verified source document, never the
//! slider preview. Keep unrelated settings and local file contents off IPC.

use super::{App, Issue, Selection, TARGETS, Target, files::Resource, patch};
use crate::{
    AppearanceDocument,
    fs_safe::{effective_uid, transaction::Snapshot},
};
use niridesk_config::{
    history::{self, Receipt},
    proof,
};
use std::{ffi::OsStr, io::ErrorKind, path::Path};

pub(super) const PALETTE: &str = "theme/theme.kdl";

/// Only the closed GTK field editor may replace a file without a theme
/// document. A recovery token never authorizes a new write.
pub(super) enum Origin {
    Recovery,
    Palette(Box<AppearanceDocument>),
    GtkField,
}

pub struct Review {
    pub(super) tree: Option<crate::niri::includes::Tree>,
    pub(super) selection: Selection,
    pub(super) source: Origin,
    pub(super) current: Resource,
    pub(super) tracked: bool,
    pub(super) receipt: Option<Receipt>,
    pub(super) required: Vec<(Target, Snapshot)>,
    pub(super) proposed: Result<String, Issue>,
    pub(super) scope: String,
    pub(super) scale: f64,
}

fn validate_theme(doc: &AppearanceDocument, target: Target, config: &Path) -> Result<(), Issue> {
    let theme = doc.values();
    // A custom font does not prevent a color-only publication. Validate
    // data for the actual format that will consume it.
    let checked = |name: &str| !name.contains(['#', ',', '$', '%', '<', '>', '&', '\'', '\x60']);
    let font = |name: &str| {
        checked(name) && crate::validate_font_family_name(name).is_ok_and(|s| s == name)
    };
    let gtk = matches!(
        target.relative(),
        "gtk-3.0/settings.ini" | "gtk-4.0/settings.ini"
    );
    let toolkit = matches!(target.relative(), "kdeglobals" | "qt6ct/qt6ct.conf");
    if ((gtk || toolkit || target.relative() == "mpv/mpv.conf") && !font(&theme.font))
        || (gtk && !(6.0..=48.0).contains(&theme.font_size))
        || ((toolkit || target.app() == App::Alacritty)
            && (!(6.0..=48.0).contains(&theme.mono_size) || !font(&theme.mono_font)))
        || ((toolkit || gtk)
            && theme.icon_theme.as_ref().is_some_and(|t| {
                !checked(t) || !crate::validate_theme_id(t).is_ok_and(|s| s == *t)
            }))
        || (target.relative() == "qt6ct/qt6ct.conf"
            && config
                .to_str()
                .is_none_or(|p| patch::safe(p).is_err() || p.chars().any(char::is_control)))
    {
        return Err(Issue::InvalidTheme);
    }
    Ok(())
}

impl Selection {
    fn previous(&self, scope: &str, version: &str) -> Result<Option<Receipt>, Issue> {
        let Some(record) = &self.record else {
            return Ok(None);
        };
        let Some((nonce, original)) = &record.undo else {
            return Ok(None);
        };
        let dir = self
            .roots
            .records(self.target, false)?
            .ok_or(Issue::Changed)?;
        let history = dir
            .child(OsStr::new("undo"), false, true)
            .map_err(|_| Issue::UnsafeRecord)?;
        let receipt = history::latest(&history, scope, effective_uid(), version)
            .map_err(|_| Issue::UnsafeRecord)?;
        let Some(receipt) = receipt
            .filter(|r| r.nonce() == nonce && proof::content(scope, r.original()) == *original)
        else {
            return Err(Issue::UnsafeRecord);
        };
        if let Some(text) = receipt.original() {
            patch::safe(text)?;
        }
        Ok(Some(receipt))
    }

    pub fn review(
        &self,
        source: &AppearanceDocument,
        scale: f64,
        render: impl Fn(&str, &Path, f64) -> Option<String>,
        known: impl Fn(&str, &Path, f64, &str) -> bool,
    ) -> Result<Review, Issue> {
        let mut review = self.recovery()?;
        let target = self.target;
        let current = &review.current;
        let tracked = review.tracked;
        let mut required = Vec::new();
        let proposed = (|| {
            if !(0.5..=4.0).contains(&scale) {
                return Err(Issue::InvalidTheme);
            }
            if !source.belongs_to(&self.roots.state) {
                return Err(Issue::Changed);
            }
            source.check_publication_source()?;
            validate_theme(source, target, &self.roots.config)?;
            let asset = |t: Target| {
                render(t.relative(), &self.roots.config, scale).ok_or(Issue::InvalidTheme)
            };
            // A selector must not point at an absent or stale palette. The
            // order in TARGETS lets followers publish dependencies first.
            for &dep in TARGETS {
                if target.required_asset() == Some(dep.relative())
                    || (target.relative() == "fcitx5/themes/niridesk/theme.conf"
                        && dep.app() == App::Fcitx5
                        && dep != target)
                {
                    let image = self.roots.resource(dep)?.image.ok_or(Issue::MissingAsset)?;
                    if image.data != asset(dep)?.as_bytes() {
                        return Err(Issue::MissingAsset);
                    }
                    required.push((dep, image));
                }
            }
            let old = current.text()?;
            let next = asset(target)?;
            patch::compose(target, old, &next, tracked, |prior| {
                super::legacy::stock_palette(target, prior)
                    || known(target.relative(), &self.roots.config, scale, prior)
            })
        })();
        review.required = required;
        review.source = Origin::Palette(Box::new(source.clone()));
        review.proposed = proposed;
        review.scale = scale;
        Ok(review)
    }

    /// A damaged appearance document must not take away a valid per-app
    /// undo. This object cannot render a replacement or grant a new opt-in.
    pub fn recovery(&self) -> Result<Review, Issue> {
        let target = self.target;
        let current = self.roots.resource(target)?;
        // A compositor palette is itself executable configuration. Bind
        // the complete active include graph to the reviewed file and only
        // replace a referenced leaf. Never create an orphan palette.
        let tree = if target.app() == App::Niri {
            let parent = current
                .path
                .parent()
                .and_then(Path::parent)
                .ok_or(Issue::UnsafeFile)?;
            let config = parent.join("config.kdl");
            let graph = crate::niri::includes::Tree::capture_slot(
                &config,
                Path::new(PALETTE),
                current.image.as_ref(),
            )
            .map_err(|_| Issue::UnsafeFile)?;
            if graph.canonical().join(PALETTE) != current.path {
                return Err(Issue::Changed);
            }
            Some(graph)
        } else {
            None
        };
        let scope = proof::scope_key(target.relative(), &current.path);
        let scope = if let Some(link) = &current.link {
            link.scope(&scope)
        } else {
            scope
        };
        let version = proof::version(&scope, current.image.as_ref());
        let tracked = self
            .record
            .as_ref()
            .is_some_and(|r| r.scope == scope && r.version == version);
        let receipt = if tracked {
            self.previous(&scope, &version)?
        } else {
            None
        };

        Ok(Review {
            tree,
            selection: self.clone(),
            source: Origin::Recovery,
            current,
            tracked,
            receipt,
            required: Vec::new(),
            proposed: Err(Issue::InvalidTheme),
            scope,
            scale: 1.0,
        })
    }
}

impl Review {
    pub fn target(&self) -> Target {
        self.selection.target
    }
    /// Only used as untrusted plain text in the confirmation dialog.
    pub fn linked_path(&self) -> Option<&Path> {
        self.current
            .link
            .as_ref()
            .map(|_| self.current.path.as_path())
    }
    pub fn follows(&self) -> bool {
        self.selection.follows()
    }
    pub fn paused(&self) -> bool {
        // The first legacy terminal update is permitted only under a
        // verified real directory. Adopting a checkout needs fresh consent.
        // Reuse this exact predicate in the grid and the background writer.
        self.follows()
            && (self.blocked().is_some()
                || !self.tracked
                    && (self.selection.mode() != super::selection::Mode::Terminal
                        || self.selection.record.is_some()
                        || self.linked_path().is_some())
                || self
                    .current
                    .image
                    .as_ref()
                    .is_none_or(|s| s.data.is_empty()))
    }
    pub fn blocked(&self) -> Option<Issue> {
        self.proposed.as_ref().err().copied()
    }
    pub fn changed(&self) -> bool {
        self.proposed.as_ref().is_ok_and(|next| {
            self.current
                .image
                .as_ref()
                .is_none_or(|image| image.data != next.as_bytes())
        })
    }
    pub fn can_undo(&self) -> bool {
        self.receipt.is_some()
    }
    pub fn undo_removes_file(&self) -> bool {
        self.receipt
            .as_ref()
            .is_some_and(|r| r.original().is_none())
    }
    pub fn exists(&self) -> bool {
        self.current.image.is_some()
    }

    // Show changed lines without unrelated private context. Never send the
    // local preview to a daemon or a diagnostic log.
    pub fn preview(&self, undo: bool) -> Result<String, Issue> {
        let next = if undo {
            self.receipt
                .as_ref()
                .ok_or(Issue::Changed)?
                .original()
                .unwrap_or_default()
        } else {
            self.proposed.as_ref().map_err(|e| *e)?.as_str()
        };
        let current = self.current.text()?.unwrap_or_default();
        let diff = crate::generate_unified_diff(current, next, self.target().relative());
        // Large unknown documents may hit the common diff's safety cap.
        // Never offer a truncated preview as an exact set of changes.
        if diff.lines().any(|line| {
            (line.starts_with("+... (") || line.starts_with("-... ("))
                && line.ends_with(" lines truncated)")
        }) {
            return Err(Issue::Custom);
        }
        Ok(diff
            .lines()
            .filter(|line| line.starts_with(['+', '-', '@', '\\']))
            .collect::<Vec<_>>()
            .join("\n"))
    }

    pub(super) fn check_dependencies(&self) -> std::io::Result<()> {
        match &self.source {
            Origin::Palette(doc) => doc.check_publication_source()?,
            Origin::GtkField => return Ok(()),
            Origin::Recovery => return Err(ErrorKind::InvalidData.into()),
        }
        for (target, image) in &self.required {
            if self
                .selection
                .roots
                .resource(*target)
                .ok()
                .and_then(|s| s.image)
                .as_ref()
                != Some(image)
            {
                return Err(ErrorKind::AlreadyExists.into());
            }
        }
        Ok(())
    }
}
