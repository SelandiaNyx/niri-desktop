//! Narrow exception for the installer-owned top-level Niri link. Never
//! traverse a link to write. Reproduce control-transaction.sh's exact
//! NUL-terminated link fingerprint, then open its literal absolute target
//! independently without links. An unrelated dotfiles tree stays protected.

use super::{
    App, Issue, Target,
    files::{Identity, Roots},
};
use crate::fs_safe::{effective_uid, transaction::Directory};
use niridesk_config::proof;
use ring::digest::{Context, SHA256};
use std::{
    fmt::Write,
    fs,
    io::ErrorKind,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

const MANIFEST: &str = "deployment-originals.tsv";
const NO: Issue = Issue::LinkedNiri;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Link {
    root: PathBuf,
    link: (u64, u64, i64, i64),
    directory: Identity,
    manifest: String,
}

fn fingerprint(path: &Path) -> Result<String, Issue> {
    let mut hash = Context::new(&SHA256);
    hash.update(path.as_os_str().as_bytes());
    hash.update(&[0]);
    let mut key = String::from("l");
    for byte in hash.finish().as_ref() {
        write!(&mut key, "{byte:02x}").map_err(|_| NO)?;
    }
    Ok(key)
}

fn matches_manifest(data: &[u8], source: &Path, dest: &Path) -> Result<(), Issue> {
    let record = std::str::from_utf8(data).map_err(|_| NO)?;
    let mut lines = record
        .split('\n')
        .filter(|l| l.split('\t').next() == Some("niri"));
    let mut columns = lines.next().ok_or(NO)?.split('\t');
    if lines.next().is_some()
        || columns.next() != Some("niri")
        || columns.next().is_none_or(str::is_empty)
        || columns.next() != Some(fingerprint(dest)?.as_str())
        || columns.next() != Some(source.to_str().ok_or(NO)?)
        || columns.next().is_some()
    {
        return Err(NO);
    }
    Ok(())
}

fn link_id(meta: &fs::Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

impl Link {
    pub(super) fn read(roots: &Roots, target: Target) -> Result<Option<Self>, Issue> {
        if !matches!(target.app(), App::Niri | App::Alacritty) {
            return Ok(None);
        }
        let source = roots.config.join("niri");
        let meta = match fs::symlink_metadata(&source) {
            Ok(meta) if meta.is_symlink() => meta,
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(NO),
        };
        let uid = effective_uid();
        if meta.uid() != uid || meta.nlink() != 1 {
            return Err(NO);
        }
        let config = Directory::open(&roots.config, uid).map_err(|_| NO)?;
        let root = fs::read_link(&source).map_err(|_| NO)?;
        if !root.is_absolute()
            || root.file_name() != Some("niri".as_ref())
            || root.components().collect::<PathBuf>().as_os_str() != root.as_os_str()
            || root.to_str().is_none_or(|p| {
                p.len() > 4096
                    || p.chars().any(|c| {
                        c.is_control()
                            || crate::text_sanitize::is_bidi_or_invisible_format(c)
                            || matches!(c, '\u{2028}' | '\u{2029}')
                    })
            })
        {
            return Err(NO);
        }
        let state = Directory::open(&roots.state, uid).map_err(|_| NO)?;
        let manifest = state
            .read(MANIFEST.as_ref(), 1024 * 1024)
            .map_err(|_| NO)?
            .ok_or(NO)?;
        if manifest.stamp.mode != 0o600 {
            return Err(NO);
        }
        matches_manifest(&manifest.data, &source, &root)?;
        let directory = Directory::open(&root, uid)
            .and_then(|d| d.identity())
            .map_err(|_| NO)?;
        let link = link_id(&meta);
        let current = fs::symlink_metadata(&source).map_err(|_| NO)?;
        if !current.is_symlink()
            || link_id(&current) != link
            || fs::read_link(&source).map_err(|_| NO)? != root
        {
            return Err(Issue::Changed);
        }
        config.verify().map_err(|_| Issue::Changed)?;
        state.verify().map_err(|_| Issue::Changed)?;
        Ok(Some(Self {
            root,
            link,
            directory,
            manifest: proof::version(MANIFEST, Some(&manifest)),
        }))
    }

    pub(super) fn scope(&self, base: &str) -> String {
        // An unrelated deployment record can change without invalidating an
        // old undo. The actual link and root must still be the same objects.
        proof::content(base, Some(&format!("{:?}.{:?}", self.link, self.directory)))
    }

    pub(super) fn directory(&self) -> Result<Directory, Issue> {
        let dir = Directory::open(&self.root, effective_uid()).map_err(|_| NO)?;
        if dir.identity()? != self.directory {
            return Err(Issue::Changed);
        }
        // Both resources are leaves in theme/. Never create a new directory
        // in an existing checkout, or accept another level of indirection.
        dir.child("theme".as_ref(), false, false).map_err(|_| NO)
    }

    pub(super) fn resource(&self, target: Target) -> Result<PathBuf, Issue> {
        match target.relative() {
            "niri/theme/theme.kdl" => Ok(self.root.join("theme/theme.kdl")),
            "niri/theme/alacritty.toml" => Ok(self.root.join("theme/alacritty.toml")),
            _ => Err(NO),
        }
    }
}
