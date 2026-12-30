//! Bind a configuration to its owned, actual installation directory.
//! Permit one explicit dotfiles link at the configured root. Its destination
//! is interpreted lexically, never recursively canonicalized through another
//! symlink. Verify both endpoints again after opening the real directory.

use super::{CONFIG, Directory, effective_uid, invalid, stale};
use std::{
    ffi::OsStr,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

type Identity = (u64, u64);
type Version = (u64, u64, i64, i64);

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Anchor {
    pub source: PathBuf,
    pub parent: Option<Identity>,
    pub link: Version,
    pub canonical: PathBuf,
    pub directory: Identity,
}

fn version(meta: &fs::Metadata) -> Version {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

fn safe(path: &Path) -> bool {
    path.to_str().is_some_and(|text| {
        !text.is_empty()
            && text.len() <= 4096
            && !text.chars().any(|c| {
                c.is_control()
                    || matches!(c, '\u{2028}' | '\u{2029}')
                    || crate::text_sanitize::is_bidi_or_invisible_format(c)
            })
    })
}

fn destination(base: &Path, raw: &Path) -> io::Result<PathBuf> {
    if !safe(raw) {
        return Err(invalid());
    }
    let mut target = if raw.is_absolute() {
        PathBuf::from("/")
    } else {
        base.to_owned()
    };
    let mut entered = false;
    for part in raw.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            // Only initial relative ascents can be normalized without
            // following a missing component or an alias in "path/../".
            Component::ParentDir if !entered && !raw.is_absolute() && target.pop() => {}
            Component::Normal(name) => {
                entered = true;
                target.push(name);
            }
            _ => return Err(invalid()),
        }
    }
    if !entered {
        return Err(invalid());
    }
    Ok(target)
}

impl Anchor {
    pub fn open(config: &Path) -> io::Result<Self> {
        let source = config.parent().ok_or_else(invalid)?;
        if !source.is_absolute()
            || !safe(source)
            || config.file_name() != Some(OsStr::new(CONFIG))
            || config.components().collect::<PathBuf>().as_os_str() != config.as_os_str()
            || source.components().any(|part| part == Component::ParentDir)
        {
            return Err(invalid());
        }
        let uid = effective_uid();
        let meta = fs::symlink_metadata(source)?;
        let link = version(&meta);
        let (parent, canonical, directory) = if meta.is_symlink() {
            if meta.uid() != uid || meta.nlink() != 1 {
                return Err(invalid());
            }
            let base = source.parent().ok_or_else(invalid)?;
            let alias = Directory::open(base, uid)?;
            let raw = fs::read_link(source)?;
            let target = destination(base, &raw)?;
            // Directory::open resolves all components with NO_SYMLINKS.
            let real = Directory::open(&target, uid)?;
            let current = fs::symlink_metadata(source)?;
            if !current.is_symlink()
                || current.uid() != uid
                || current.nlink() != 1
                || version(&current) != link
                || fs::read_link(source)?.as_os_str() != raw.as_os_str()
            {
                return Err(stale());
            }
            alias.verify()?;
            real.verify()?;
            (Some(alias.identity()?), target, real.identity()?)
        } else {
            let real = Directory::open(source, uid)?;
            if real.identity()? != (meta.dev(), meta.ino()) {
                return Err(stale());
            }
            real.verify()?;
            (None, source.to_owned(), real.identity()?)
        };
        Ok(Self {
            source: source.to_owned(),
            parent,
            link,
            canonical,
            directory,
        })
    }

    pub fn check(&self) -> io::Result<()> {
        if Self::open(&self.source.join(CONFIG))? != *self {
            return Err(stale());
        }
        Ok(())
    }
}
