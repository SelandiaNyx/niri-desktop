//! Disposable, owned directories below a private caller-selected root.
//! Pin both ends of the entry at creation. A path is available for consumers
//! that need it, but Drop never walks or deletes through that path. It first
//! inventories the pinned tree, claims only verified names and does not cross
//! mount points. Missing support or uncertain ownership leaves data in place.

use super::{DIRECTORY, Directory, changed, denied, publish::scratch_name};
use rustix::fs::{Dir, Mode, OFlags, ResolveFlags, mkdirat, openat2};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

mod cleanup;
#[cfg(test)]
mod tests;

// A checked XDG root itself may live on a different filesystem. Descending
// below that root is stricter, including same-device bind mounts.
const DIRECT: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

fn child(parent: &File, name: &OsStr, directory: bool) -> io::Result<File> {
    super::basename(name)?;
    // O_PATH | O_NOFOLLOW pins a final symlink itself. Never open a FIFO,
    // device or socket for data, even if it replaces an ordinary file.
    let flags = if directory {
        DIRECTORY
    } else {
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC
    };
    Ok(openat2(parent, name, flags, Mode::empty(), DIRECT)?.into())
}

pub struct PrivateStage {
    parent: Directory,
    directory: Directory,
    sealed: Option<cleanup::Entry>,
    authored: Option<BTreeMap<PathBuf, cleanup::Image>>,
}

impl Directory {
    /// Create an exclusive child, never adopt a pre-existing directory for
    /// recursive deletion. A random suffix also makes stale PID/time names
    /// and concurrent creators independent. No permission repair on a race.
    pub fn private_stage(self, label: &str) -> io::Result<PrivateStage> {
        if label.is_empty()
            || label.contains('/')
            || label.contains("..")
            || label.bytes().any(|c| c.is_ascii_control())
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.private_stage_named(super::publish::random_name(label)?)
    }

    /// For crate-internal clients with a tighter Unix address budget. The
    /// caller chooses a random basename. The same exclusive mkdir and held
    /// descriptors are mandatory regardless of a short or predictable name.
    pub(crate) fn private_stage_named(self, name: String) -> io::Result<PrivateStage> {
        super::basename(OsStr::new(&name))?;
        if self.uid != crate::effective_uid() {
            return Err(denied());
        }
        self.verify()?;
        self.require_private()?;
        mkdirat(&self.file, name.as_str(), Mode::from_raw_mode(0o700))?;
        // mkdirat has no atomic open-and-return-fd variant. Refuse any
        // unexpected contents or metadata before arming automatic cleanup.
        let file = child(&self.file, OsStr::new(&name), true)?;
        let directory = Directory::checked(file, self.path.join(&name), self.uid)?;
        directory.require_private()?;
        for entry in Dir::read_from(&directory.file)? {
            if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
                return Err(changed());
            }
        }
        let stage = PrivateStage {
            parent: self,
            directory,
            sealed: None,
            authored: None,
        };
        stage.verify()?;
        Ok(stage)
    }
}

impl PrivateStage {
    /// Allocate an exclusive 0700 child of the checked application runtime.
    /// Never pass a fixture name to the root resolver itself. That resolver
    /// can legitimately reuse existing application directories, which gives
    /// a caller no authority to clean their contents.
    pub fn in_runtime(label: &str) -> io::Result<Self> {
        let root = crate::private_runtime_or_temp_dir("")?;
        Directory::open(&root, crate::effective_uid())?.private_stage(label)
    }

    pub fn path(&self) -> &Path {
        &self.directory.path
    }

    pub fn directory(&self) -> &Directory {
        &self.directory
    }

    /// A listener owns its socket separately. Do not adopt any names left
    /// behind at shutdown, even if the new occupant is a different socket.
    /// Sealing an empty tree up front would reject normal socket creation
    /// and removal because both operations change directory timestamps.
    pub(crate) fn require_empty_on_drop(&mut self) {
        self.authored.get_or_insert_default();
    }

    /// A streaming writer can change the length until it is closed. Never
    /// infer its identity from the directory contents at shutdown. Only the
    /// caller's still-open inode, at the expected names, may be retired.
    pub(super) fn seal_stream(&mut self, pin: &File, names: &[&OsStr]) -> io::Result<()> {
        if self.authored.as_ref().is_none_or(|map| !map.is_empty()) || self.sealed.is_some() {
            return Err(denied());
        }
        let known = cleanup::Image::read(pin)?;
        let mut expected = BTreeMap::new();
        for name in names {
            let current = child(&self.directory.file, name, false)?;
            if cleanup::Image::read(&current)? != known {
                return Err(changed());
            }
            expected.insert(PathBuf::from(name), known);
        }
        self.authored = Some(expected);
        self.seal()
    }

    pub(crate) fn create_output(&self, name: &OsStr, data: &[u8]) -> io::Result<()> {
        if self.authored.is_some() || self.sealed.is_some() {
            return Err(denied());
        }
        self.directory.create_private(name, data)
    }

    /// Write an input once under the pinned stage, including nested KDL
    /// fragments. Do not use an absolute reopen or traverse a child mount.
    pub fn create_input(&mut self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.verify_root()?;
        if self.sealed.is_some()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(denied());
        }
        // Arm the allowlist before touching a nested component. Also on a
        // failed first write, never adopt a sibling another writer created.
        let inputs = self.authored.get_or_insert_default();
        let mut relative = PathBuf::new();
        let mut folder = Directory::checked(
            self.directory.file.try_clone()?,
            self.directory.path.clone(),
            self.parent.uid,
        )?;
        for name in path.parent().ok_or_else(denied)?.iter() {
            relative.push(name);
            let known = inputs.get(&relative);
            if known.is_none() {
                // EEXIST on a first visit is a conflict, even if the
                // directory happens to be empty, private and owned by us.
                mkdirat(&folder.file, name, Mode::from_raw_mode(0o700))?;
            }
            folder = Directory::checked(
                child(&folder.file, name, true)?,
                folder.path.join(name),
                self.parent.uid,
            )?;
            folder.require_private()?;
            let current = cleanup::Image::read(&folder.file)?;
            if let Some(previous) = known {
                current.check_input(*previous)?;
            } else {
                inputs.insert(relative.clone(), current);
            }
        }
        let name = path.file_name().ok_or_else(denied)?;
        let stamp = folder.create_tracked(name, data)?;
        let pin = child(&folder.file, name, false)?;
        inputs.insert(path.to_owned(), cleanup::Image::published(&pin, stamp)?);
        Ok(())
    }

    /// A reviewed build, unlike a parser, creates arbitrary new output.
    /// Check the exact original inputs before allowing those new names.
    pub fn begin_outputs(&mut self) -> io::Result<()> {
        if self.sealed.is_some() || self.authored.is_none() {
            return Err(denied());
        }
        self.verify_root()?;
        cleanup::inventory(self)?;
        self.verify_root()?;
        self.authored = None;
        Ok(())
    }

    /// Pin one directory produced by a child. Never inspect a substituted
    /// link or a mounted checkout via its public path.
    pub fn output_directory(&self, name: &OsStr) -> io::Result<File> {
        self.verify_root()?;
        let output = child(&self.directory.file, name, true)?;
        let meta = output.metadata()?;
        if meta.uid() != self.parent.uid || meta.dev() != self.directory.file.metadata()?.dev() {
            return Err(denied());
        }
        Ok(output)
    }

    fn name(&self) -> io::Result<&OsStr> {
        self.path().file_name().ok_or_else(denied)
    }

    /// The two descriptors keep the original inodes alive, preventing inode
    /// reuse after removal. Recheck the public route before handing it out.
    fn verify_root(&self) -> io::Result<()> {
        self.parent.verify()?;
        self.parent.require_private()?;
        self.directory.require_private()?;
        let live = child(&self.parent.file, self.name()?, true)?.metadata()?;
        if (live.dev(), live.ino()) != self.directory.identity()?
            || live.dev() != self.parent.file.metadata()?.dev()
            || live.uid() != self.parent.uid
        {
            return Err(changed());
        }
        Ok(())
    }
    /// Freeze a completed input-only tree before running a validator. Late
    /// entries are not accepted as validation inputs or cleanup candidates.
    pub fn seal(&mut self) -> io::Result<()> {
        if self.sealed.is_some() {
            return Err(changed());
        }
        self.verify_root()?;
        self.sealed = Some(cleanup::inventory(self)?);
        self.verify_root()
    }

    /// Revalidate the route, including the sealed input list if present.
    pub fn verify(&self) -> io::Result<()> {
        self.verify_root()?;
        if let Some(plan) = &self.sealed
            && *plan != cleanup::inventory(self)?
        {
            return Err(changed());
        }
        Ok(())
    }
}

impl Drop for PrivateStage {
    fn drop(&mut self) {
        // Do not retry from a fresh inventory on failure. A retry could
        // mistake a concurrent save for an artifact of this operation.
        let _ = cleanup::retire(self);
    }
}
