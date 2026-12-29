//! Stage a bounded copy of Niri's actual include graph for reviewed changes.
//! Resolve an explicitly configured top-level dotfiles link once. Descendants
//! must be local, owned, ordinary files beneath that pinned root. Never copy a
//! neighbouring tree, expand a home token, or follow a link in an include.

use super::validate_niri_config;
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Snapshot},
    },
    system_ops::{TempStageDir, create_unique_stage_dir},
};
use kdl::KdlDocument;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

const MAX_BYTES: usize = 512 * 1024;
const MAX_ALL: usize = 8 * 1024 * 1024;
const MAX_FILES: usize = 128;
const MAX_DEPTH: usize = 16;
const CONFIG: &str = "config.kdl";

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}
fn stale() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

pub(crate) fn parse(text: &str) -> io::Result<KdlDocument> {
    // kdl v1's nom parser recurses into child nodes, slash-dashes, and
    // *each* slash or star inside a block comment. Bound all three before
    // calling it, even if that conservatively counts tokens in a string.
    if text.len() > MAX_BYTES || text.contains('\0') {
        return Err(invalid());
    }
    let blocks = text.matches('{').count();
    let omitted = text.matches("/-").count();
    let comment = text.contains("/*");
    if blocks > 128 || omitted > 32 || comment && text.matches(['/', '*']).count() > 256 {
        return Err(invalid());
    }
    let parse = || text.parse().map_err(|_| invalid());
    if blocks + omitted <= 4 && !comment {
        return parse();
    }
    // Worker stacks are small and nom expands considerably in debug builds.
    // Reserve a temporary larger stack for complex files only. A failed
    // thread spawn disables this editor instead of aborting the desktop.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn_scoped(scope, parse)
            .map_err(|_| invalid())?
            .join()
            .map_err(|_| invalid())?
    })
}

#[derive(Clone, PartialEq, Eq)]
struct Anchor {
    source: PathBuf,
    link: (u64, u64, i64, i64),
    canonical: PathBuf,
    directory: (u64, u64),
}

impl Anchor {
    fn open(config: &Path) -> io::Result<Self> {
        let source = config.parent().ok_or_else(invalid)?;
        if !source.is_absolute() || config.file_name() != Some(OsStr::new(CONFIG)) {
            return Err(invalid());
        }
        let uid = effective_uid();
        let meta = fs::symlink_metadata(source)?;
        let canonical = if meta.is_symlink() && meta.uid() == uid {
            // Accept a single explicit Niri directory link, not an arbitrary
            // symlinked parent or a linked configuration fragment.
            Directory::open(source.parent().ok_or_else(invalid)?, uid)?;
            fs::canonicalize(source)?
        } else {
            source.to_owned()
        };
        let directory = Directory::open(&canonical, uid)?.identity()?;
        Ok(Self {
            source: source.to_owned(),
            link: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            canonical,
            directory,
        })
    }

    fn check(&self) -> io::Result<()> {
        if Self::open(&self.source.join(CONFIG))? != *self {
            return Err(stale());
        }
        Ok(())
    }
}

fn relative(raw: &str) -> io::Result<&Path> {
    let path = Path::new(raw);
    if raw.len() > 512
        || raw.starts_with('~')
        || raw.contains(['\\', '$'])
        || raw
            .chars()
            .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
        || path.extension() != Some(OsStr::new("kdl"))
        || path.components().count() > 12
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || path.components().collect::<PathBuf>().as_os_str() != path.as_os_str()
    {
        return Err(invalid());
    }
    Ok(path)
}

fn read(root: &Path, rel: &Path) -> io::Result<Option<Snapshot>> {
    let mut parent = Directory::open(root, effective_uid())?;
    for child in rel.parent().ok_or_else(invalid)?.iter() {
        parent = parent.child(child, false, false)?;
    }
    let name = rel.file_name().ok_or_else(invalid)?;
    match fs::symlink_metadata(root.join(rel)) {
        Ok(meta) if !meta.is_file() => return Err(invalid()),
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let file = parent.read(name, MAX_BYTES)?;
    parent.verify()?;
    Ok(file)
}

/// A private graph captured before user confirmation. Comparison includes
/// optional file absence, directory identity, inode timestamps and all bytes.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Tree {
    root: Anchor,
    members: BTreeMap<PathBuf, Option<Snapshot>>,
}

impl Tree {
    pub(crate) fn resolve(config: &Path) -> io::Result<PathBuf> {
        Ok(Anchor::open(config)?.canonical)
    }

    pub(crate) fn capture(config: &Path, target: &Path, expected: &Snapshot) -> io::Result<Self> {
        Self::capture_slot(config, target, Some(expected))
    }

    /// Missing leaves are eligible only when a real optional include
    /// reserves that exact path. Absence of the include itself is distinct.
    pub(crate) fn capture_slot(
        config: &Path,
        target: &Path,
        expected: Option<&Snapshot>,
    ) -> io::Result<Self> {
        let root = Anchor::open(config)?;
        let mut members = BTreeMap::new();
        let mut queue = vec![(PathBuf::from(CONFIG), false, 0_usize)];
        let mut budget = MAX_ALL;
        while let Some((rel, optional, depth)) = queue.pop() {
            if depth > MAX_DEPTH || members.len() >= MAX_FILES || members.contains_key(&rel) {
                return Err(invalid());
            }
            let source = read(&root.canonical, &rel)?;
            if let Some(snapshot) = source.as_ref() {
                budget = budget
                    .checked_sub(snapshot.data.len())
                    .ok_or_else(invalid)?;
                let doc = parse(std::str::from_utf8(&snapshot.data).map_err(|_| invalid())?)?;
                for node in doc.nodes().iter().filter(|n| n.name().value() == "include") {
                    if queue.len() >= MAX_FILES
                        || node.get(1).is_some()
                        || node.children().is_some()
                    {
                        return Err(invalid());
                    }
                    let name = node
                        .get(0)
                        .and_then(|e| e.value().as_string())
                        .ok_or_else(invalid)?;
                    let optional = match node.get("optional") {
                        Some(e) => e.value().as_bool().ok_or_else(invalid)?,
                        None => false,
                    };
                    let path = rel.parent().ok_or_else(invalid)?.join(relative(name)?);
                    queue.push((path, optional, depth + 1));
                }
            } else if !optional {
                return Err(invalid());
            }
            members.insert(rel, source);
        }
        if members.get(target).map(Option::as_ref) != Some(expected) {
            return Err(invalid());
        }
        root.check()?;
        Ok(Self { root, members })
    }

    pub(crate) fn canonical(&self) -> &Path {
        &self.root.canonical
    }

    /// Recheck every source before publication, including optional includes
    /// which did not exist at the time of review. Never implicitly rebase.
    pub(crate) fn verify(&self, installed: Option<(&Path, &Snapshot)>) -> io::Result<()> {
        self.verify_slot(installed.map(|(path, image)| (path, Some(image))))
    }

    pub(crate) fn verify_slot(
        &self,
        installed: Option<(&Path, Option<&Snapshot>)>,
    ) -> io::Result<()> {
        self.root.check()?;
        for (path, old) in &self.members {
            let expected = match installed {
                Some((target, image)) if target == path => image,
                _ => old.as_ref(),
            };
            if read(&self.root.canonical, path)?.as_ref() != expected {
                return Err(stale());
            }
        }
        self.root.check()
    }

    fn stage(&self, target: &Path, proposal: Option<&str>) -> io::Result<TempStageDir> {
        // The managed replacement must be a leaf. New references would
        // require a different graph and could escape the staged directory.
        if !self.members.contains_key(target)
            || proposal
                .map(parse)
                .transpose()?
                .is_some_and(|doc| doc.nodes().iter().any(|n| n.name().value() == "include"))
        {
            return Err(invalid());
        }
        let stage = create_unique_stage_dir("niridesk-reviewed-kdl")?;
        let root = Directory::open(&stage.0, effective_uid())?;
        root.require_private()?;
        for (path, image) in &self.members {
            let data = if path == target {
                proposal.map(str::as_bytes)
            } else {
                image.as_ref().map(|s| s.data.as_slice())
            };
            let Some(bytes) = data else {
                continue;
            };
            let mut folder = root.reopen()?;
            for part in path.parent().ok_or_else(invalid)?.iter() {
                folder = folder.child(part, true, true)?;
            }
            folder.create_private(path.file_name().ok_or_else(invalid)?, bytes)?;
        }
        Ok(stage)
    }

    /// Synchronous counterpart for the desktop's dedicated theme writer,
    /// which also runs outside a Tokio runtime. Do not block a UI thread or
    /// enter an existing runtime to validate an included palette.
    pub(crate) fn validate_worker(
        &self,
        path: &'static str,
        proposal: Option<&str>,
    ) -> io::Result<()> {
        use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
        use crate::polkit::run_command_output_bounded_sync;
        let stage = self.stage(Path::new(path), proposal)?;
        for relative in proposal.map(|_| path).into_iter().chain([CONFIG]) {
            let mut cmd = sanitized_std_command("niri", SessionEnvScope::Minimal)?;
            cmd.args(["validate", "-c"]).arg(stage.0.join(relative));
            let out = run_command_output_bounded_sync(
                cmd,
                std::time::Duration::from_secs(5),
                1024 * 1024,
                "niri validate",
            )
            .map_err(|_| invalid())?;
            if !out.status.success() {
                return Err(invalid());
            }
        }
        self.verify(None)
    }

    pub(crate) async fn validate(&self, path: &'static str, proposal: String) -> io::Result<()> {
        let copy = self.clone();
        let stage =
            tokio::task::spawn_blocking(move || copy.stage(Path::new(path), Some(&proposal)))
                .await
                .map_err(|_| invalid())??;
        validate_niri_config(stage.0.join(path))
            .await
            .map_err(|_| invalid())?;
        validate_niri_config(stage.0.join(CONFIG))
            .await
            .map_err(|_| invalid())?;
        Ok(())
    }
}
