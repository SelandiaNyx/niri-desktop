//! Inspect metadata only, under this host's standard persistent journal.
//! Never read log entries, follow links, rotate active files or sweep /run.
//! The machine identifier is only a directory component, never UI or log data.

use super::{Issue, Outcome, RootScope};
use crate::{cmd_env::resolve_polkit_target, fs_safe};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 16_384;
type Identity = (u64, u64);
type FileStamp = (Identity, i64, i64, u64);

#[derive(PartialEq, Eq)]
pub(super) struct Inventory {
    scope: RootScope,
    directory: PathBuf,
    identity: Identity,
    tool: PathBuf,
    archived: BTreeMap<String, FileStamp>,
}

fn local_folder(raw: &str) -> Result<PathBuf, Issue> {
    let id = raw.strip_suffix('\n').unwrap_or(raw);
    if id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || id.bytes().all(|b| b == b'0')
    {
        return Err(Issue::Unavailable);
    }
    Ok(Path::new("/var/log/journal").join(id))
}

fn trusted(meta: &fs::Metadata) -> bool {
    meta.uid() == 0 && meta.mode() & 0o022 == 0 && !meta.is_symlink()
}

fn pinned_dir(path: &Path) -> Result<Identity, Issue> {
    for part in path.ancestors().skip(1) {
        let m = metadata(part)?;
        if !trusted(&m) || !m.is_dir() {
            return Err(Issue::Unavailable);
        }
    }
    let dir = metadata(path)?;
    if !trusted(&dir) || !dir.is_dir() {
        return Err(Issue::Unavailable);
    }
    Ok((dir.dev(), dir.ino()))
}

fn metadata(path: &Path) -> Result<fs::Metadata, Issue> {
    fs::symlink_metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Issue::NoJournal,
        _ => Issue::Unavailable,
    })
}

fn archived(name: &str) -> bool {
    name.ends_with(".journal~") || name.ends_with(".journal") && name.contains('@')
}

fn arguments(tool: &Path, dir: &Path, days: u16) -> Result<Vec<String>, Issue> {
    if !matches!(days, 7 | 30 | 90) {
        return Err(Issue::Stale);
    }
    Ok(vec![
        tool.to_str().ok_or(Issue::Unavailable)?.to_owned(),
        "--no-pager".into(),
        format!("--directory={}", dir.to_str().ok_or(Issue::Unavailable)?),
        format!("--vacuum-time={days}days"),
    ])
}

impl Inventory {
    pub(super) fn read() -> Result<Self, Issue> {
        let tool = resolve_polkit_target("journalctl").ok_or(Issue::ToolMissing)?;
        let (meta, id) = fs_safe::read_string_with_metadata_bounded_strict(
            Path::new("/etc/machine-id"),
            64,
            true,
        )
        .map_err(|_| Issue::Unavailable)?;
        if !trusted(&meta) {
            return Err(Issue::Unavailable);
        }
        let directory = local_folder(&id)?;
        let identity = pinned_dir(&directory)?;
        let scope = RootScope::check(std::slice::from_ref(&directory))?;
        let mut files = BTreeMap::new();
        for (index, entry) in fs::read_dir(&directory)
            .map_err(|_| Issue::Unavailable)?
            .enumerate()
        {
            if index >= MAX_ENTRIES {
                return Err(Issue::Unavailable);
            }
            let entry = entry.map_err(|_| Issue::Unavailable)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Issue::Unavailable)?;
            if !name.ends_with(".journal") && !name.ends_with(".journal~") {
                continue;
            }
            let meta = metadata(&entry.path())?;
            if !trusted(&meta) || !meta.is_file() || meta.dev() != identity.0 || meta.nlink() != 1 {
                return Err(Issue::Unavailable);
            }
            // Active files are allowed to grow during the review. Fail closed
            // if rotation changes the set of archived files before consent.
            if archived(&name) {
                files.insert(
                    name,
                    (
                        (meta.dev(), meta.ino()),
                        meta.ctime(),
                        meta.ctime_nsec(),
                        meta.blocks().saturating_mul(512),
                    ),
                );
            }
        }
        if pinned_dir(&directory)? != identity {
            return Err(Issue::Stale);
        }
        Ok(Self {
            scope,
            directory,
            identity,
            tool,
            archived: files,
        })
    }

    pub(super) fn arguments(&self, days: u16) -> Result<Vec<String>, Issue> {
        arguments(&self.tool, &self.directory, days)
    }
    pub(super) fn count(&self) -> usize {
        self.archived.len()
    }
    pub(super) fn bytes(&self) -> u64 {
        self.archived
            .values()
            .fold(0u64, |n, r| n.saturating_add(r.3))
    }

    pub(super) fn after(&self, current: &Self) -> Result<Outcome, Issue> {
        if self.identity != current.identity
            || self.scope != current.scope
            || self.directory != current.directory
        {
            return Err(Issue::Unconfirmed);
        }
        removed(&self.archived, &current.archived)
    }
}

fn removed(
    before: &BTreeMap<String, FileStamp>,
    after: &BTreeMap<String, FileStamp>,
) -> Result<Outcome, Issue> {
    let mut result = Outcome {
        removed_files: 0,
        removed_bytes: 0,
    };
    for (name, stamp) in before {
        match after.get(name) {
            Some(now) if now == stamp => (),
            Some(_) => return Err(Issue::Unconfirmed),
            None => {
                result.removed_files += 1;
                result.removed_bytes = result.removed_bytes.saturating_add(stamp.3);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod checks {
    use super::*;
    #[test]
    fn machine_id_never_supplies_a_path_or_arbitrary_option() {
        let id = "a1".repeat(16);
        let dir = local_folder(&format!("{id}\n")).unwrap();
        assert_eq!(dir, Path::new("/var/log/journal").join(&id));
        for x in [
            "".into(),
            "0".repeat(32),
            id.to_uppercase(),
            format!("{id}\n\n"),
            format!("../{}", "a".repeat(29)),
        ] {
            assert!(local_folder(&x).is_err());
        }
        let tool = Path::new("/usr/bin/journalctl");
        for days in [0, 1, 6, 8, 31, 365, 65535] {
            assert!(arguments(tool, &dir, days).is_err());
        }
        for days in [7, 30, 90] {
            assert_eq!(
                arguments(tool, &dir, days).unwrap(),
                vec![
                    "/usr/bin/journalctl",
                    "--no-pager",
                    &format!("--directory=/var/log/journal/{id}"),
                    &format!("--vacuum-time={days}days")
                ]
            );
        }
    }

    #[test]
    fn journal_review_excludes_active_logs_and_rejects_replacements() {
        assert!(!archived("system.journal"));
        assert!(!archived("user-1000.journal"));
        assert!(archived("system@123.journal"));
        assert!(archived("system@123.journal~"));
        assert!(!archived("system@123.journal.tmp"));
        let before = BTreeMap::from([
            ("a".into(), ((1, 2), 3, 4, 4096)),
            ("b".into(), ((1, 3), 3, 4, 8192)),
        ]);
        let mut after = before.clone();
        assert_eq!(removed(&before, &after).unwrap().removed_files, 0);
        after.remove("b");
        assert_eq!(
            removed(&before, &after).unwrap(),
            Outcome {
                removed_files: 1,
                removed_bytes: 8192
            }
        );
        after.insert("a".into(), ((1, 5), 3, 4, 4096));
        assert_eq!(removed(&before, &after), Err(Issue::Unconfirmed));
    }
}
