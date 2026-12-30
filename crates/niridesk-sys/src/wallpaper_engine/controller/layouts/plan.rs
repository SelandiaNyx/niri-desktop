//! Resolve exactly the sources named in a committed layout. No library
//! scan, title lookup, preview substitution or special URL interpretation.
//! Only the selected files and project manifests are opened on a worker.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::wallpaper_engine::wallpaperd_client::concrete;

use super::{RuntimeLayout, Session};
use crate::wallpaper_engine::{
    WallpaperDisplayPrefs, WallpaperDocument, WallpaperError, WallpaperItem, WallpaperKind,
    WallpaperStateFile, describe_standalone_media_file, parse_workshop_project_dir,
};
use WallpaperError::{InvalidConfig, RendererBusy, RendererRejected};

pub(super) struct Plan {
    rows: Vec<(String, Arc<WallpaperItem>, WallpaperDisplayPrefs)>,
    pub(super) offline: BTreeSet<String>,
}

impl Plan {
    pub(super) fn entries(&self) -> Vec<(&str, &WallpaperItem, &WallpaperDisplayPrefs)> {
        self.rows
            .iter()
            .map(|(name, source, display)| (name.as_str(), source.as_ref(), display))
            .collect()
    }
}

#[derive(PartialEq, Eq)]
struct Expected {
    key: String,
    path: PathBuf,
    kind: WallpaperKind,
}

impl From<&WallpaperItem> for Expected {
    fn from(item: &WallpaperItem) -> Self {
        Self {
            key: item.canonical_key.clone(),
            path: item.media_path.clone(),
            kind: item.kind,
        }
    }
}

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|p| !p.chars().any(char::is_control))
        && !path.components().any(|part| part == Component::ParentDir)
}

/// Retain the catalog identity only when the exact key or exact media
/// path is unambiguous. Aliases, thumbnails and titles are not identities.
fn expected(key: &str, library: &[WallpaperItem]) -> Result<Option<Expected>, WallpaperError> {
    let mut matches = library
        .iter()
        .filter(|item| item.canonical_key == key || item.media_path.to_str() == Some(key))
        .map(Expected::from);
    let first = matches.next();
    if matches.any(|next| Some(&next) != first.as_ref()) {
        return Err(RendererRejected);
    }
    Ok(first)
}

fn media(
    key: &str,
    reviewed: Option<Expected>,
    state: &WallpaperStateFile,
) -> Result<WallpaperItem, WallpaperError> {
    let path = Path::new(key);
    if !absolute(path) {
        return Err(RendererRejected);
    }
    let info = std::fs::symlink_metadata(path).map_err(|_| RendererRejected)?;
    let item = if info.is_dir() {
        // The existing parser confines the file to the project folder and
        // bounds project.json. A changed target needs a new catalog review.
        parse_workshop_project_dir(path, &path.join("project.json"), state)
    } else if info.is_file() {
        // A neighboring project must not redirect an explicit media path.
        describe_standalone_media_file(path, state)
    } else {
        None
    }
    .ok_or(RendererRejected)?;
    if !matches!(item.kind, WallpaperKind::Image | WallpaperKind::Video)
        || !absolute(&item.media_path)
        || !item.media_path.is_file()
        || reviewed.is_some_and(|old| {
            old.kind != item.kind
                || old.path.as_os_str() != item.media_path.as_os_str()
                || (info.is_dir() && old.key != item.canonical_key)
        })
    {
        return Err(RendererRejected);
    }
    Ok(item)
}

fn current(document: &WallpaperDocument) -> Result<(), WallpaperError> {
    if !document.is_current()? {
        return Err(InvalidConfig("wallpaper settings changed".into()));
    }
    Ok(())
}

fn resolve_files(
    document: &WallpaperDocument,
    targets: BTreeSet<String>,
    reviewed: BTreeMap<String, Option<Expected>>,
) -> Result<Plan, WallpaperError> {
    current(document)?;
    let state = document.values();
    let mut sources = BTreeMap::new();
    for (key, reference) in reviewed {
        let item = media(&key, reference, state)?;
        sources.insert(key, Arc::new(item));
    }
    let mut rows = Vec::with_capacity(targets.len());
    for name in &targets {
        let selection = state
            .effective_selection_for_output(Some(name))
            .ok_or(RendererRejected)?;
        let source = sources.get(&selection.path).ok_or(RendererRejected)?;
        // A saved preview must never implicitly start the original video
        // or a web/scene project. Restore it as an explicit image instead.
        if !matches!(
            (selection.mode.as_str(), source.kind),
            ("preview" | "image", WallpaperKind::Image) | ("live" | "video", WallpaperKind::Video)
        ) {
            return Err(RendererRejected);
        }
        let display = state.effective_display_for_output(Some(&source.canonical_key), Some(name));
        rows.push((name.clone(), Arc::clone(source), display));
    }
    let offline = state
        .outputs
        .iter()
        .filter(|(name, entry)| !entry.is_empty() && !targets.contains(*name))
        .map(|(name, _)| name.clone())
        .collect();
    // A slow disk lookup may have crossed a change, even when the new
    // document happens to name the same files. The actual IPC transaction
    // has a separate owner and generation check at the renderer.
    current(document)?;
    Ok(Plan { rows, offline })
}

impl Session {
    pub(super) async fn resolve(
        &mut self,
        document: &WallpaperDocument,
        connected: &[String],
        library: &[WallpaperItem],
    ) -> Result<Plan, WallpaperError> {
        if connected.is_empty() || self.lookup.upgrade().is_some() {
            return Err(RendererBusy);
        }
        let state = document.values();
        if !RuntimeLayout::requested(document)
            || state
                .outputs
                .iter()
                .any(|(name, entry)| !entry.is_empty() && !concrete(name))
        {
            return Err(RendererRejected);
        }
        let mut targets = BTreeSet::new();
        let mut reviewed = BTreeMap::new();
        for name in connected {
            if !concrete(name) || !targets.insert(name.clone()) {
                return Err(RendererRejected);
            }
            let selection = state
                .effective_selection_for_output(Some(name))
                .ok_or(RendererRejected)?;
            if !reviewed.contains_key(&selection.path) {
                reviewed.insert(selection.path.clone(), expected(&selection.path, library)?);
            }
        }
        let document = document.clone();
        self.lookup(move || resolve_files(&document, targets, reviewed))
            .await
    }

    pub(super) async fn resolve_mirror(
        &mut self,
        document: &WallpaperDocument,
        library: &[WallpaperItem],
        key: &str,
        path: &Path,
    ) -> Result<WallpaperItem, WallpaperError> {
        let selection = document
            .values()
            .selection
            .as_ref()
            .ok_or(RendererRejected)?;
        if !matches!(selection.mode.as_str(), "live" | "video")
            || (selection.path != key && path.to_str() != Some(selection.path.as_str()))
        {
            return Err(RendererBusy);
        }
        let identity = selection.path.clone();
        let reviewed = expected(&identity, library)?;
        let document = document.clone();
        self.lookup(move || {
            current(&document)?;
            let item = media(&identity, reviewed, document.values())?;
            current(&document)?;
            Ok(item)
        })
        .await
    }

    async fn lookup<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> Result<T, WallpaperError> + Send + 'static,
    ) -> Result<T, WallpaperError> {
        if self.lookup.upgrade().is_some() {
            return Err(RendererBusy);
        }
        let guard = Arc::new(());
        self.lookup = Arc::downgrade(&guard);
        let worker = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            work()
        });
        tokio::time::timeout(Duration::from_millis(900), worker)
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
            .map_err(std::io::Error::other)?
    }
}

/// Remember the confirmed selection scope independently of the active subset.
/// A file edit or redirected project must not turn a hotplug into a new
/// selection. A disconnected output may need its original binding later.
#[derive(Default)]
pub(super) struct Sources {
    global: Option<crate::wallpaper_engine::WallpaperSelectionEntry>,
    overrides: BTreeMap<String, crate::wallpaper_engine::WallpaperSelectionEntry>,
    files: BTreeMap<String, Expected>,
}

impl Sources {
    fn selections(state: &WallpaperStateFile) -> Self {
        Self {
            global: state.selection.clone(),
            overrides: state
                .outputs
                .iter()
                .filter_map(|(name, entry)| Some((name.clone(), entry.selection.clone()?)))
                .collect(),
            files: BTreeMap::new(),
        }
    }

    pub(super) fn check(&self, state: &WallpaperStateFile) -> Result<(), WallpaperError> {
        let new = Self::selections(state);
        if self.global != new.global || self.overrides != new.overrides {
            return Err(RendererBusy);
        }
        Ok(())
    }

    pub(super) fn compatible(&self, plan: &Plan) -> bool {
        plan.rows.iter().all(|(_, item, _)| {
            self.files
                .get(&item.canonical_key)
                .is_none_or(|old| old == &Expected::from(item.as_ref()))
        })
    }

    pub(super) fn remember(&mut self, plan: &Plan, explicit: Option<&WallpaperStateFile>) {
        if let Some(state) = explicit {
            *self = Self::selections(state);
        }
        for (_, item, _) in &plan.rows {
            self.files
                .insert(item.canonical_key.clone(), Expected::from(item.as_ref()));
        }
    }
}
