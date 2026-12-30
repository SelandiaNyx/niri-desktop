//! Reverse lookup for one installed store package, only after a Manage click.
//! A manifest is a list of candidate paths. The active XDG file, selected
//! file version and reverse package ownership must still agree on selection.
//! Never launch a program, inspect its running state or modify the package.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::{
    DesktopPackage, MAX_PACKAGE_FILES, MAX_SIBLINGS, PackageError, launcher_path,
    probe_desktop_package, resolve_polkit_target,
};
use crate::apps_and_store::{
    DesktopAppEntry, current_launcher, parse_desktop_entry_str, xdg_application_dirs,
};
use crate::autostart::validate_desktop_id;
use crate::fs_safe::read_string_with_metadata_bounded_strict;
use crate::text_sanitize::sanitize_single_line;

#[cfg(test)]
mod tests;

const ENTRY_LIMIT: usize = 256 * 1024;
type Manifest = BTreeMap<PathBuf, String>;

/// The UI receives labels and an opaque selection index. Keep command lines
/// out of the picker, error messages and diagnostics. Do not serialize this
/// observation as authority to open a future application.
struct Choice {
    path: PathBuf,
    id: String,
    version: String,
    english: String,
    chinese: String,
}

pub struct PackageLaunchers {
    package: String,
    manifest: Manifest,
    choices: Vec<Choice>,
}

fn manifest(bytes: &[u8], roots: &[PathBuf]) -> Result<Manifest, PackageError> {
    if bytes.len() >= MAX_PACKAGE_FILES
        || bytes.contains(&0)
        || !bytes.is_empty() && !bytes.ends_with(b"\n")
    {
        return Err(PackageError::Blocked);
    }
    let mut files = Manifest::new();
    for line in bytes.split(|b| *b == b'\n').filter(|v| !v.is_empty()) {
        // A line break inside a package filename must not turn its suffix
        // into another launchable record. Recheck the exact path with -Qo.
        if !line.starts_with(b"/") {
            return Err(PackageError::Blocked);
        }
        if !line.ends_with(b".desktop") {
            continue;
        }
        let path = Path::new(std::str::from_utf8(line).map_err(|_| PackageError::Blocked)?);
        let mut locations = roots.iter().filter_map(|dir| path.strip_prefix(dir).ok());
        let Some(relative) = locations.next() else {
            // Sessions, autostart files, examples and other data are not apps.
            continue;
        };
        if locations.next().is_some()
            || !launcher_path(path)
            || path.components().collect::<PathBuf>().as_os_str() != path.as_os_str()
            || files.len() >= MAX_SIBLINGS
        {
            return Err(PackageError::Blocked);
        }
        let id = relative
            .to_str()
            .ok_or(PackageError::Blocked)?
            .replace('/', "-");
        validate_desktop_id(&id).map_err(|_| PackageError::Blocked)?;
        if files.insert(path.to_owned(), id).is_some() {
            return Err(PackageError::Blocked);
        }
    }
    Ok(files)
}

fn trusted(path: &Path) -> bool {
    // Do not let a symlink in a writable directory borrow the package of
    // a trusted target. The root itself has no parent and is not replaced.
    path.ancestors()
        .take_while(|p| p.parent().is_some())
        .all(|p| {
            fs::symlink_metadata(p).is_ok_and(|m| {
                m.uid() == 0
                    && m.mode() & 0o022 == 0
                    && if p == path {
                        m.is_file() && m.nlink() == 1
                    } else {
                        m.is_dir()
                    }
            })
        })
}

fn visible_section(text: &str) -> bool {
    let mut in_main = false;
    let mut seen = false;
    let mut keys = BTreeSet::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_main = line == "[Desktop Entry]";
            if seen == in_main {
                return false;
            }
            seen = true;
        } else if in_main {
            let Some((key, value)) = line.split_once('=') else {
                return false;
            };
            let key = key.trim();
            if key.is_empty()
                || !keys.insert(key)
                || matches!(key, "Hidden" | "NoDisplay") && value.trim() != "false"
            {
                return false;
            }
        } else if !seen {
            return false;
        }
    }
    seen && !(keys.contains("OnlyShowIn") && keys.contains("NotShowIn"))
}

/// Reuse the desktop scanner and its bounded single-ID priority search,
/// including the ambiguous slash/dash case and hidden higher-priority files.
fn read_choice(
    path: &Path,
    id: &str,
    roots: &[PathBuf],
    trusted: fn(&Path) -> bool,
) -> Option<(DesktopAppEntry, String)> {
    if !trusted(path) {
        return None;
    }
    let (meta, text) = read_string_with_metadata_bounded_strict(path, ENTRY_LIMIT, true).ok()?;
    if !visible_section(&text) {
        return None;
    }
    let app = parse_desktop_entry_str(id, path, &text)?;
    let live = current_launcher(&app, roots)?;
    if live.target != (meta.dev(), meta.ino()) || live.text != text || !trusted(path) {
        return None;
    }
    Some((app, live.version))
}

async fn files_for(package: &str) -> Result<Vec<u8>, PackageError> {
    let pacman = resolve_polkit_target("pacman").ok_or(PackageError::Unavailable)?;
    DesktopPackage::query_file_list(package, &pacman).await
}

impl PackageLaunchers {
    /// One bounded local package query. Resolve only files in this manifest.
    pub async fn inspect(package: &str) -> Result<Self, PackageError> {
        let bytes = files_for(package).await?;
        let package = package.to_owned();
        tokio::task::spawn_blocking(move || {
            Self::from_files(package, &bytes, &xdg_application_dirs(), trusted)
        })
        .await
        .map_err(|_| PackageError::Unavailable)?
    }

    fn from_files(
        package: String,
        bytes: &[u8],
        roots: &[PathBuf],
        trust: fn(&Path) -> bool,
    ) -> Result<Self, PackageError> {
        let manifest = manifest(bytes, roots)?;
        let choices = manifest
            .iter()
            .filter_map(|(path, id)| {
                let (app, version) = read_choice(path, id, roots, trust)?;
                Some(Choice {
                    path: path.clone(),
                    id: id.clone(),
                    version,
                    english: sanitize_single_line(app.localized_name("en_US"), 160),
                    chinese: sanitize_single_line(app.localized_name("zh_CN"), 160),
                })
            })
            .collect();
        Ok(Self {
            package,
            manifest,
            choices,
        })
    }

    /// Distinguish a package with no application from hidden, overridden
    /// or unverifiable entries. Never silently substitute a remaining sibling.
    pub fn skipped(&self) -> usize {
        self.manifest.len() - self.choices.len()
    }

    /// Even a single visible application can be one of several siblings.
    pub fn is_unambiguous(&self) -> bool {
        self.choices.len() == 1 && self.skipped() == 0
    }

    pub fn labels(&self, chinese: bool) -> impl ExactSizeIterator<Item = (&str, &str)> {
        self.choices.iter().map(move |v| {
            let name = if chinese { &v.chinese } else { &v.english };
            (name.as_str(), v.id.as_str())
        })
    }

    /// Selection can outlive a store refresh. Requery both directions and
    /// recheck the actual XDG winner *after* the last asynchronous query.
    pub async fn resolve(&self, index: usize) -> Result<DesktopAppEntry, PackageError> {
        let choice = self.choices.get(index).ok_or(PackageError::Invalid)?;
        let bytes = files_for(&self.package).await?;
        let owner = probe_desktop_package(&choice.path).await?;
        if owner.as_ref().map(DesktopPackage::name) != Some(&self.package) {
            return Err(PackageError::Changed);
        }
        let roots = xdg_application_dirs();
        if manifest(&bytes, &roots)? != self.manifest {
            return Err(PackageError::Changed);
        }
        let (path, id, version) = (
            choice.path.clone(),
            choice.id.clone(),
            choice.version.clone(),
        );
        tokio::task::spawn_blocking(move || {
            let (app, current) =
                read_choice(&path, &id, &roots, trusted).ok_or(PackageError::Changed)?;
            if current != version {
                return Err(PackageError::Changed);
            }
            Ok(app)
        })
        .await
        .map_err(|_| PackageError::Unavailable)?
    }
}
