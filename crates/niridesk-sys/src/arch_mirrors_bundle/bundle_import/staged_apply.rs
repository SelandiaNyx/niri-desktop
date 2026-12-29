//! An immutable, shareable review. Loading a different path cannot change a
//! pending confirmation. A per-file apply runs only after an explicit choice.
//! No user-controlled payload, parser output or path enters Debug or the UI.

use super::{
    super::{
        BUNDLE_FORMAT_VERSION, PORTABLE_BUNDLE_ALLOWLIST, PortableBundleExportOutcome,
        PortableBundleRoots as Roots, PortableScope as Scope, bundle_export::Destination,
    },
    archive,
    location::Archive,
    prepare::{self, Export},
    transaction::Change,
};
use crate::system_ops::SystemOpsError as Error;
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableBundleAction {
    Export,
    Import,
    Undo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableBundleStatus {
    Ready,
    Same,
    Missing,
    Protected,
    InvalidProfile,
    Location,
    NoFields,
    NoUndo,
    Shape,
    Tree,
    LegacyOnly,
}

#[derive(Debug)]
pub struct PortableBundleItem {
    pub scope: Option<Scope>,
    /// Public, compile-time registry name only. Never taken from an archive.
    pub legacy: Option<&'static str>,
    pub status: PortableBundleStatus,
    pub details: String,
    pub creating: bool,
    pub removing: bool,
}

struct Review {
    action: PortableBundleAction,
    version: u32,
    payload: u64,
    items: Vec<PortableBundleItem>,
    changes: Vec<Change>,
    from: Option<Archive>,
    to: Option<Destination>,
    sources: Vec<Export>,
}

#[derive(Clone)]
pub struct PortableBundlePreview(Arc<Review>);

impl fmt::Debug for PortableBundlePreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PortableBundlePreview")
            .field("action", &self.action())
            .field("version", &self.version())
            .field("items", &self.items().len())
            .finish()
    }
}

fn denied() -> Error {
    Error::PermissionDenied("untrusted or inaccessible bundle".into())
}
fn changed() -> Error {
    Error::Validation("review no longer current".into())
}

async fn worker<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| changed())?
}

impl Review {
    fn new(action: PortableBundleAction) -> Self {
        Self {
            action,
            version: BUNDLE_FORMAT_VERSION,
            payload: 0,
            items: Vec::new(),
            changes: Vec::new(),
            from: None,
            to: None,
            sources: Vec::new(),
        }
    }

    fn add(&mut self, scope: Scope, entry: Result<(Change, String), PortableBundleStatus>) {
        let mut item = PortableBundleItem::new(scope);
        match entry {
            Ok((change, diff)) => {
                item.creating = change.target.before.is_none();
                item.removing = change.next.is_none();
                item.details = diff;
                self.changes.push(change);
            }
            Err(status) => item.status = status,
        }
        self.items.push(item);
    }

    fn load(roots: Roots, action: PortableBundleAction, path: PathBuf) -> Result<Self, Error> {
        let mut review = Self::new(action);
        match action {
            PortableBundleAction::Export => {
                review.to = Some(Destination::new(&path).map_err(|_| denied())?);
                for &scope in Scope::ALL {
                    let mut item = PortableBundleItem::new(scope);
                    match prepare::export(&roots, scope) {
                        Ok((profile, diff)) => {
                            item.details = diff;
                            review.payload += profile.payload.len() as u64;
                            review.sources.push(profile);
                        }
                        Err(status) => item.status = status,
                    }
                    review.items.push(item);
                }
            }
            PortableBundleAction::Undo => {
                for &scope in Scope::ALL {
                    review.add(scope, prepare::change(&roots, scope, None));
                }
            }
            PortableBundleAction::Import => {
                let (source, bytes) = Archive::read(&path).map_err(|_| denied())?;
                let data = archive::decode(&bytes)?;
                review.version = data.version;
                review.from = Some(source);
                for (name, raw) in data.files {
                    review.payload += raw.len() as u64;
                    if let Some(scope) = Scope::of(&name, data.version) {
                        review.add(
                            scope,
                            prepare::change(&roots, scope, Some((data.version, &raw))),
                        );
                    } else {
                        let legacy = PORTABLE_BUNDLE_ALLOWLIST
                            .iter()
                            .find(|(p, _)| *p == name)
                            .map(|(p, _)| *p)
                            .ok_or_else(denied)?;
                        review.items.push(PortableBundleItem {
                            scope: None,
                            legacy: Some(legacy),
                            status: PortableBundleStatus::LegacyOnly,
                            details: String::new(),
                            creating: false,
                            removing: false,
                        });
                    }
                }
            }
        }
        Ok(review)
    }
}

impl PortableBundleItem {
    fn new(scope: Scope) -> Self {
        Self {
            scope: Some(scope),
            legacy: None,
            status: PortableBundleStatus::Ready,
            details: String::new(),
            creating: false,
            removing: false,
        }
    }
}

impl PortableBundlePreview {
    pub fn items(&self) -> &[PortableBundleItem] {
        &self.0.items
    }
    pub fn payload_bytes(&self) -> u64 {
        self.0.payload
    }
    pub fn version(&self) -> u32 {
        self.0.version
    }
    pub fn action(&self) -> PortableBundleAction {
        self.0.action
    }

    /// Studio passes its actual trusted Niri profile. Resolve remaining XDG
    /// roots only on the worker, never as a side effect of building a card.
    pub async fn inspect(
        config: PathBuf,
        action: PortableBundleAction,
        path: PathBuf,
    ) -> Result<Self, Error> {
        let roots = worker(move || {
            let mut roots = Roots::from_default_paths();
            if config.file_name() != Some("config.kdl".as_ref()) || !config.is_absolute() {
                return Err(denied());
            }
            roots.niri_dir = config.parent().ok_or_else(denied)?.to_owned();
            Ok(roots)
        })
        .await?;
        Self::open(Some(roots), action, path).await
    }

    async fn open(
        roots: Option<Roots>,
        action: PortableBundleAction,
        path: PathBuf,
    ) -> Result<Self, Error> {
        let mut review = worker(move || {
            Review::load(
                roots.unwrap_or_else(Roots::from_default_paths),
                action,
                path,
            )
        })
        .await?;
        // Validate the staged local include graph, never the archived root.
        // Missing niri or an invalid unrelated include blocks only that entry.
        for change in &review.changes {
            if change.validate().await.is_err()
                && let Some(item) = review
                    .items
                    .iter_mut()
                    .find(|i| i.scope == Some(change.target.scope))
            {
                item.status = PortableBundleStatus::Tree;
            }
        }
        review.changes.retain(|change| {
            review.items.iter().any(|i| {
                i.scope == Some(change.target.scope) && i.status == PortableBundleStatus::Ready
            })
        });
        Ok(Self(Arc::new(review)))
    }

    /// Each confirmed scope has an independent receipt. Reusing an old
    /// handle after changing the archive or the target must fail.
    pub async fn apply(&self, scope: Scope, cancelled: Arc<AtomicBool>) -> Result<(), Error> {
        let plan = self.0.clone();
        worker(move || {
            let change = plan
                .changes
                .iter()
                .find(|c| c.target.scope == scope)
                .ok_or_else(changed)?;
            change
                .publish(plan.from.as_ref(), &cancelled)
                .map_err(|_| changed())
        })
        .await
    }

    pub async fn export(
        &self,
        cancelled: Arc<AtomicBool>,
    ) -> Result<PortableBundleExportOutcome, Error> {
        let plan = self.0.clone();
        worker(move || {
            let target = plan.to.as_ref().ok_or_else(changed)?;
            let files = plan
                .sources
                .iter()
                .map(|p| (p.target.scope, p.payload.clone()))
                .collect::<Vec<_>>();
            target
                .publish(&files, || {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(std::io::ErrorKind::Interrupted.into());
                    }
                    for data in &plan.sources {
                        let source = &data.target;
                        let dir = source.parent.open(false)?;
                        source.verify(&dir, source.before.as_ref())?;
                    }
                    Ok(())
                })
                .map_err(|_| changed())
        })
        .await
    }
}

pub async fn preview_portable_bundle(path: &Path) -> Result<PortableBundlePreview, Error> {
    PortableBundlePreview::open(None, PortableBundleAction::Import, path.to_owned()).await
}
pub async fn preview_portable_bundle_in(
    roots: &Roots,
    path: &Path,
) -> Result<PortableBundlePreview, Error> {
    PortableBundlePreview::open(
        Some(roots.clone()),
        PortableBundleAction::Import,
        path.to_owned(),
    )
    .await
}
pub async fn preview_portable_undo() -> Result<PortableBundlePreview, Error> {
    PortableBundlePreview::open(None, PortableBundleAction::Undo, PathBuf::new()).await
}
pub async fn preview_portable_export(path: &Path) -> Result<PortableBundlePreview, Error> {
    PortableBundlePreview::open(None, PortableBundleAction::Export, path.to_owned()).await
}
pub(in crate::arch_mirrors_bundle) async fn export_from(
    roots: Option<Roots>,
    path: &Path,
) -> Result<PortableBundleExportOutcome, Error> {
    PortableBundlePreview::open(roots, PortableBundleAction::Export, path.to_owned())
        .await?
        .export(Arc::new(AtomicBool::new(false)))
        .await
}

#[cfg(test)]
impl PortableBundlePreview {
    pub(in crate::arch_mirrors_bundle) async fn local(
        roots: &Roots,
        action: PortableBundleAction,
        path: &Path,
    ) -> Result<Self, Error> {
        Self::open(Some(roots.clone()), action, path.to_owned()).await
    }
}
