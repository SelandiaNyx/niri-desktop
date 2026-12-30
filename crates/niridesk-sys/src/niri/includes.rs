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
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
};

const MAX_BYTES: usize = 512 * 1024;
pub(super) const MAX_ALL: usize = 8 * 1024 * 1024;
pub(super) const MAX_FILES: usize = 128;
pub(super) const MAX_DEPTH: usize = 16;
pub(super) const CONFIG: &str = "config.kdl";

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

mod anchor;
mod installation;
use anchor::Anchor;
pub(crate) use installation::Installation;

pub(super) fn relative(raw: &str) -> io::Result<&Path> {
    let path = Path::new(raw);
    if raw.len() > 512
        || raw.starts_with('~')
        || raw.contains(['\\', '$'])
        || raw.chars().any(|c| {
            matches!(c, '\u{2028}' | '\u{2029}')
                || c.is_control()
                || crate::text_sanitize::is_bidi_or_invisible_format(c)
        })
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

/// Resolve paths relative to the referring file. Reject unknown or repeated
/// properties so optionality cannot be read differently by the two parsers.
pub(super) fn reference(parent: &Path, node: &kdl::KdlNode) -> io::Result<(PathBuf, bool)> {
    if node.get(1).is_some() || node.children().is_some() {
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
    if node.entries().len() != 1 + usize::from(node.get("optional").is_some()) {
        return Err(invalid());
    }
    Ok((
        parent.parent().ok_or_else(invalid)?.join(relative(name)?),
        optional,
    ))
}

/// Verify one bound member without requiring a complete graph, including
/// for the display watchdog before its optional conf directory exists.
pub(super) fn read(root: &Path, rel: &Path) -> io::Result<Option<Snapshot>> {
    use rustix::fs::{CWD, FileType, Mode, OFlags, ResolveFlags, fstat, openat2};
    use rustix::io::Errno;
    // An installation may live on any mount. Inside it, forbid a mounted
    // fragment or directory alias, including a bind to the same device.
    // Pin an ordinary inode before reading bytes or opening a device/FIFO.
    let file_flags = OFlags::PATH | OFlags::CLOEXEC;
    let dir_flags = file_flags | OFlags::DIRECTORY;
    let base = openat2(
        CWD,
        root,
        dir_flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
    let folder = rel.parent().ok_or_else(invalid)?;
    let slot = if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    };
    let pin = openat2(&base, slot, dir_flags, Mode::empty(), flags)?;
    let identity = fstat(&pin)?;
    let mut parent = Directory::open(root, effective_uid())?;
    for child in folder.iter() {
        parent = parent.child(child, false, false)?;
    }
    if parent.identity()? != (identity.st_dev, identity.st_ino) {
        return Err(stale());
    }
    let name = rel.file_name().ok_or_else(invalid)?;
    let inspect = || -> io::Result<Option<(u64, u64)>> {
        match openat2(&pin, name, file_flags, Mode::empty(), flags) {
            Ok(leaf) => {
                let meta = fstat(&leaf)?;
                if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile
                    || meta.st_nlink != 1
                    || meta.st_uid != effective_uid()
                {
                    return Err(invalid());
                }
                Ok(Some((meta.st_dev, meta.st_ino)))
            }
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    };
    let expected = inspect()?;
    let file = parent.read(name, MAX_BYTES)?;
    if expected != file.as_ref().map(|f| (f.stamp.dev, f.stamp.ino)) || inspect()? != expected {
        return Err(stale());
    }
    parent.verify()?;
    Ok(file)
}

/// A private graph captured before user confirmation. Comparison includes
/// optional file absence, directory identity, inode timestamps and all bytes.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Tree {
    root: Anchor,
    members: BTreeMap<PathBuf, Option<Snapshot>>,
    // The display trial deliberately does not create conf/ until the user
    // chooses Keep. Other publishers retain their existing directory rules.
    sparse: bool,
}

fn member(root: &Path, path: &Path, missing_parent: bool) -> io::Result<Option<Snapshot>> {
    match read(root, path) {
        // ENOENT alone denotes a vacant slot. A symlink, redirected
        // mount, permission error or non-directory is still a refusal.
        Err(e) if missing_parent && e.kind() == ErrorKind::NotFound => Ok(None),
        result => result,
    }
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
        Self::collect(config, target, expected, false)
    }

    pub(super) fn for_display(
        config: &Path,
        target: &Path,
        expected: Option<&Snapshot>,
    ) -> io::Result<Self> {
        Self::collect(config, target, expected, true)
    }

    fn collect(
        config: &Path,
        target: &Path,
        expected: Option<&Snapshot>,
        sparse: bool,
    ) -> io::Result<Self> {
        let root = Anchor::open(config)?;
        let mut members = BTreeMap::new();
        let mut queue = vec![(PathBuf::from(CONFIG), false, 0_usize)];
        let mut budget = MAX_ALL;
        while let Some((rel, optional, depth)) = queue.pop() {
            if depth > MAX_DEPTH || members.len() >= MAX_FILES || members.contains_key(&rel) {
                return Err(invalid());
            }
            let source = member(&root.canonical, &rel, sparse && optional)?;
            if let Some(snapshot) = source.as_ref() {
                budget = budget
                    .checked_sub(snapshot.data.len())
                    .ok_or_else(invalid)?;
                let doc = parse(std::str::from_utf8(&snapshot.data).map_err(|_| invalid())?)?;
                for node in doc.nodes().iter().filter(|n| n.name().value() == "include") {
                    if queue.len() >= MAX_FILES {
                        return Err(invalid());
                    }
                    let (path, optional) = reference(&rel, node)?;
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
        Ok(Self {
            root,
            members,
            sparse,
        })
    }

    pub(crate) fn canonical(&self) -> &Path {
        &self.root.canonical
    }

    /// A shared identity for the configured installation. Compare it before
    /// and after an operation in addition to the file revision. An explicit
    /// link is part of the identity, including replacement to the same path.
    /// A real directory's ctime is excluded because writing a sibling advances it.
    pub(crate) fn installation(config: &Path) -> io::Result<(PathBuf, String)> {
        use niridesk_config::proof;
        let anchor = Anchor::open(config)?;
        let mut scope = proof::scope_key("niri-installation-v1", &anchor.source);
        if let Some((parent_dev, parent_ino)) = anchor.parent {
            let (dev, ino, sec, nsec) = anchor.link;
            scope.push_str(&format!(
                ".link.{parent_dev}.{parent_ino}.{dev}.{ino}.{sec}.{nsec}"
            ));
        }
        let (dev, ino) = anchor.directory;
        scope.push_str(&format!(".root.{dev}.{ino}"));
        let digest = proof::scope_key(&scope, &anchor.canonical);
        Ok((anchor.canonical, digest))
    }

    pub(super) fn for_snapshot(config: &Path) -> io::Result<Self> {
        let expected = read(&Self::resolve(config)?, Path::new(CONFIG))?.ok_or_else(invalid)?;
        Self::capture(config, Path::new(CONFIG), &expected)
    }

    pub(super) fn members(&self) -> &BTreeMap<PathBuf, Option<Snapshot>> {
        &self.members
    }

    /// Creating the first conf/ directory or exchanging a root entry can
    /// advance a real directory's ctime. Only account for that one clock.
    /// In particular, never adopt a new root inode or a replacement link.
    pub(super) fn after_root_entry_change(&mut self) -> io::Result<()> {
        if self.root.source == self.root.canonical {
            let now = Anchor::open(&self.root.source.join(CONFIG))?;
            self.root.link.2 = now.link.2;
            self.root.link.3 = now.link.3;
        }
        self.root.check()
    }

    /// An exchange of a root-level file and the subsequent unlink of its
    /// scratch sibling both advance the parent ctime. Only this reviewed
    /// multi-file publisher may refresh that clock, never a link identity,
    /// parent inode or another graph member. Reopen before AND after unlink.
    pub(super) fn snapshot_installed(
        &self,
        path: &Path,
        installed: Option<&Snapshot>,
    ) -> io::Result<Self> {
        let mut next = self.clone();
        if path.parent() == Some(Path::new("")) {
            next.after_root_entry_change()?;
        }
        *next.members.get_mut(path).ok_or_else(invalid)? = installed.cloned();
        next.verify(None)?;
        Ok(next)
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
            if member(
                &self.root.canonical,
                path,
                self.sparse && expected.is_none(),
            )?
            .as_ref()
                != expected
            {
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
        self.validate_slot(Path::new(path), Some(proposal)).await
    }

    /// Validate the exact graph reviewed by the user. Undoing a creation
    /// removes only that slot. Niri must still accept the resulting root.
    pub(crate) async fn validate_slot(
        &self,
        target: &Path,
        proposal: Option<String>,
    ) -> io::Result<()> {
        let copy = self.clone();
        let path = target.to_owned();
        let check_leaf = proposal.is_some();
        let stage = tokio::task::spawn_blocking(move || copy.stage(&path, proposal.as_deref()))
            .await
            .map_err(|_| invalid())??;
        if check_leaf {
            validate_niri_config(stage.0.join(target))
                .await
                .map_err(|_| invalid())?;
        }
        validate_niri_config(stage.0.join(CONFIG))
            .await
            .map_err(|_| invalid())?;
        Ok(())
    }
}
