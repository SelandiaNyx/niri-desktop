//! Resolve the first main logind.conf and lexically ordered drop-ins. A
//! higher-priority directory wins ties. Pin all participating public inputs
//! for save and undo; reject masks, private files, ambiguous names and aliases.
//! No command, glob expansion, writable search path or credential lookup.

use super::{Action, Issue, Key, LIMIT, PATH, Settings, document::changed_key, inspect};
use crate::{
    SystemTarget,
    proof::{self, Operation},
};
use niridesk_fs::transaction::{Directory, Snapshot};
use rustix::fs::{CWD, Dir, Mode, OFlags, ResolveFlags, openat2};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::Path,
};

const ROOTS: [&str; 4] = ["etc", "run", "usr/local/lib", "usr/lib"];
const MAIN: &str = "logind.conf";
const DROPS: &str = "logind.conf.d";
const NAME: &str = "50-niridesk-power.conf";
const MAX_ENTRIES: usize = 256;
const MAX_LAYERS: usize = 64;

fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
fn invalid(issue: Issue) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, issue)
}

fn optional<T>(value: io::Result<T>) -> io::Result<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read(
    base: &Directory,
    parent: &Directory,
    path: &Path,
    gid: u32,
) -> io::Result<Option<Snapshot>> {
    // Inspect metadata and links with O_PATH *before* opening contents.
    let Some(stamp) = optional(base.public_stamp(path, gid, LIMIT))? else {
        return Ok(None);
    };
    let name = path.file_name().ok_or_else(changed)?;
    let file = parent.read(name, LIMIT)?.ok_or_else(changed)?;
    if file.stamp != stamp || base.public_stamp(path, gid, LIMIT)? != stamp {
        return Err(changed());
    }
    parent.verify()?;
    base.verify()?;
    settings(&file)?;
    Ok(Some(file))
}

fn settings(file: &Snapshot) -> io::Result<Settings> {
    let text = std::str::from_utf8(&file.data).map_err(|_| invalid(Issue::Unsupported))?;
    inspect(Some(text)).map_err(invalid)
}

pub fn read_public(etc: &Directory, gid: u32) -> io::Result<Option<Snapshot>> {
    let parent = etc.child("systemd".as_ref(), false, false)?;
    let Some(dir) = optional(parent.child(DROPS.as_ref(), false, false))? else {
        return Ok(None);
    };
    let path = Path::new(PATH)
        .strip_prefix("/etc")
        .map_err(|_| changed())?;
    read(etc, &dir, path, gid)
}

/// Re-open the known child directory without mount crossings (including bind
/// mounts) and compare the descriptor before enumerating it. The /run and
/// /usr roots themselves may legitimately live on separate filesystems.
fn pin(root: &Path, base: &Directory, relative: &str, child: &Directory) -> io::Result<File> {
    let flags = OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NONBLOCK;
    let dir: File = openat2(CWD, root, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)?.into();
    let same = |file: &File, checked: &Directory| -> io::Result<()> {
        let meta = file.metadata()?;
        if (meta.dev(), meta.ino()) != checked.identity()? {
            return Err(changed());
        }
        Ok(())
    };
    same(&dir, base)?;
    let fd: File = openat2(
        &dir,
        relative,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?
    .into();
    same(&fd, child)?;
    Ok(fd)
}

fn list(file: &File, entries: &mut usize) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    let mut dir = Dir::read_from(file)?;
    while let Some(entry) = dir.read() {
        if *entries == MAX_ENTRIES {
            return Err(invalid(Issue::Unsupported));
        }
        *entries += 1;
        let entry = entry?;
        let raw = entry.file_name().to_bytes();
        if !raw.ends_with(b".conf") {
            continue;
        }
        if raw.starts_with(b".")
            || !raw
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(c))
        {
            return Err(invalid(Issue::Ambiguous));
        }
        names.push(
            entry
                .file_name()
                .to_str()
                .map_err(|_| invalid(Issue::Unsupported))?
                .to_owned(),
        );
    }
    Ok(names)
}

struct Source {
    settings: Settings,
    version: String,
}

impl Source {
    fn new(index: usize, name: &str, file: &Snapshot) -> io::Result<Self> {
        Ok(Self {
            settings: settings(file)?,
            version: proof::version(&format!("login-source-v1/{index}/{name}"), Some(file)),
        })
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Context {
    before: Settings,
    after: Settings,
    peers: String,
}

impl Context {
    /// The production helper supplies "/" and root ownership unconditionally.
    /// Test trees can be inspected but are never a helper argument.
    pub fn inspect(
        root: &Path,
        uid: u32,
        gid: u32,
        expected: Option<&Snapshot>,
    ) -> io::Result<Self> {
        let anchor = Directory::open(root, uid)?;
        let mut main = None;
        let mut drops = BTreeMap::new();
        let mut entries = 0;
        let mut seen = false;
        for (index, prefix) in ROOTS.into_iter().enumerate() {
            let base = Path::new(prefix)
                .iter()
                .try_fold(anchor.reopen()?, |dir, name| dir.child(name, false, false));
            let Some(base) = optional(base)? else {
                if index == 0 {
                    return Err(changed());
                }
                continue;
            };
            let Some(unit) = optional(base.child("systemd".as_ref(), false, false))? else {
                if index == 0 {
                    return Err(changed());
                }
                continue;
            };
            let path = root.join(prefix);
            pin(&path, &base, "systemd", &unit)?;
            if main.is_none()
                && let Some(file) = read(&base, &unit, Path::new("systemd/logind.conf"), gid)?
            {
                main = Some(Source::new(index, MAIN, &file)?);
            }
            if let Some(dir) = optional(unit.child(DROPS.as_ref(), false, false))? {
                let fd = pin(&path, &base, "systemd/logind.conf.d", &dir)?;
                for name in list(&fd, &mut entries)? {
                    if name == NAME && index != 0 {
                        // Creating or deleting our file would also mask or
                        // reveal the entire lower-priority fragment.
                        return Err(invalid(Issue::Ambiguous));
                    }
                    if drops.contains_key(&name) {
                        continue;
                    }
                    let rel = Path::new("systemd/logind.conf.d").join(&name);
                    let image = read(&base, &dir, &rel, gid)?.ok_or_else(changed)?;
                    if name == NAME {
                        if expected != Some(&image) || seen {
                            return Err(changed());
                        }
                        seen = true;
                    } else {
                        if drops.len() == MAX_LAYERS {
                            return Err(invalid(Issue::Unsupported));
                        }
                        drops.insert(name.clone(), Source::new(index, &name, &image)?);
                    }
                }
                dir.verify()?;
            }
            if index == 0
                && (seen != expected.is_some() || read_public(&base, gid)?.as_ref() != expected)
            {
                return Err(changed());
            }
            unit.verify()?;
            base.verify()?;
        }
        anchor.verify()?;
        let mut result = Self::default();
        if let Some(main) = main {
            result.before = main.settings;
            result.peers.push_str(&main.version);
        }
        for (name, layer) in drops {
            let section = if name.as_str() < NAME {
                &mut result.before
            } else {
                &mut result.after
            };
            section.overlay(layer.settings);
            result.peers.push_str(&layer.version);
        }
        Ok(result)
    }

    pub fn has_peers(&self) -> bool {
        !self.peers.is_empty()
    }

    pub fn version(&self, image: Option<&Snapshot>) -> String {
        let revision = proof::version(SystemTarget::LoginPower.id(), image);
        proof::content(&format!("login-v1/{revision}"), Some(&self.peers))
    }

    pub fn configured(&self, local: Settings, key: Key) -> Option<Action> {
        self.after
            .get(key)
            .or(local.get(key))
            .or(self.before.get(key))
    }

    pub fn editable(&self, local: Settings, key: Key) -> Result<(), Issue> {
        if self.after.get(key).is_some() {
            return Err(Issue::Overridden);
        }
        if !Key::EDITABLE.contains(&key)
            || self
                .configured(local, key)
                .is_some_and(|v| !Action::EDITABLE.contains(&v))
        {
            return Err(Issue::Unsupported);
        }
        Ok(())
    }

    pub fn check(
        &self,
        before: Option<&str>,
        after: Option<&str>,
        op: Operation,
    ) -> Result<Key, Issue> {
        let key = changed_key(before, after, op)?;
        // A first creation may reveal an earlier action when undone.
        // Both directions must be among the reviewed capabilities.
        self.editable(inspect(before)?, key)?;
        self.editable(inspect(after)?, key)?;
        Ok(key)
    }
}
