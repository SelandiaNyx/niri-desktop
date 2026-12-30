//! Package archive pruning through pacman-contrib. Inspect configured cache roots
//! and the complete NUL-delimited paccache dry run unprivileged. Recheck metadata
//! and pin the roots, package names and retention rule before requesting Polkit.
//! This never runs a general-purpose delete command or clears the pacman database.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use super::PackageOpOutcome;
use super::guard::validate_arch_package_name;
use super::sanitize::is_bidi_or_format_char;
use super::transaction::{self, PREVIEW_TIMEOUT, PackageError};
use crate::cmd_env::resolve_polkit_target;
use crate::polkit::run_command_output_bounded_async;

const MAX_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_FILES: usize = 16384;
const MAX_DIRS: usize = 32;
const MAX_ARGUMENT_BYTES: usize = 96 * 1024;
const EMPTY: &str = "==> no candidate packages found for pruning\n";
const HEADER: &str = "==> Candidate packages:\n";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    path: PathBuf,
    bytes: u64,
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheCleanupPlan {
    keep: usize,
    executable: PathBuf,
    roots: Vec<PathBuf>,
    packages: BTreeSet<String>,
    files: Vec<Candidate>,
    archive_count: usize,
    bytes: u64,
}

fn valid_path(path: &Path) -> bool {
    path.is_absolute()
        && path != Path::new("/")
        && path.as_os_str().len() < 4096
        && !path.components().any(|c| c == Component::ParentDir)
        && path.to_str().is_some_and(|s| {
            !s.chars()
                .any(|c| c.is_control() || is_bidi_or_format_char(c))
        })
}

fn trusted_metadata(path: &Path) -> Result<fs::Metadata, PackageError> {
    let meta = fs::symlink_metadata(path).map_err(|_| PackageError::CacheUnverified)?;
    if meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.is_symlink() {
        return Err(PackageError::CacheUnverified);
    }
    Ok(meta)
}

fn checked_roots(configured: &str) -> Result<Vec<PathBuf>, PackageError> {
    let mut roots = BTreeSet::new();
    for line in configured.lines() {
        let path: PathBuf = Path::new(line).components().collect();
        if !valid_path(&path) || roots.len() >= MAX_DIRS {
            return Err(PackageError::CacheUnverified);
        }
        // Refuse a symlink or writable ancestor, even if the leaf itself is owned
        // by root. Otherwise an unprivileged rename could redirect the root scan.
        for parent in path.ancestors() {
            if !trusted_metadata(parent)?.is_dir() {
                return Err(PackageError::CacheUnverified);
            }
        }
        roots.insert(path);
    }
    if roots.is_empty() {
        return Err(PackageError::CacheUnverified);
    }
    Ok(roots.into_iter().collect())
}

fn read_candidate(path: &Path) -> Result<Candidate, PackageError> {
    let meta = trusted_metadata(path)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(PackageError::CacheUnverified);
    }
    Ok(Candidate {
        path: path.to_owned(),
        bytes: meta.len(),
        device: meta.dev(),
        inode: meta.ino(),
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

fn archive_name(filename: &str) -> Result<&str, PackageError> {
    let (stem, ext) = filename
        .rsplit_once(".pkg.tar")
        .ok_or(PackageError::CacheUnverified)?;
    if !ext.is_empty()
        && !ext
            .strip_prefix('.')
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric()))
    {
        return Err(PackageError::CacheUnverified);
    }
    // Name can itself contain many hyphens. Match pkgver-pkgrel-arch from the right.
    let mut parts = stem.rsplitn(4, '-');
    for _ in 0..3 {
        if !parts
            .next()
            .is_some_and(|s| !s.is_empty() && !s.contains(char::is_whitespace))
        {
            return Err(PackageError::CacheUnverified);
        }
    }
    let name = parts.next().ok_or(PackageError::CacheUnverified)?;
    validate_arch_package_name(name).map_err(|_| PackageError::CacheUnverified)?;
    Ok(name)
}

fn parse(
    keep: usize,
    executable: PathBuf,
    roots: Vec<PathBuf>,
    text: &str,
    inspect: impl Fn(&Path) -> Result<Candidate, PackageError>,
) -> Result<CacheCleanupPlan, PackageError> {
    if text == EMPTY {
        return Err(PackageError::CacheEmpty);
    }
    let (records, summary) = text
        .strip_prefix(HEADER)
        .and_then(|body| body.rsplit_once('\0'))
        .ok_or(PackageError::CacheUnverified)?;
    let expected = summary
        .strip_prefix("\n==> finished dry run: ")
        .and_then(|s| s.strip_suffix(")\n"))
        .and_then(|s| s.split_once(" candidates (disk space saved: "))
        .filter(|(_, size)| !size.is_empty() && !size.chars().any(char::is_control))
        .and_then(|(count, _)| count.parse::<usize>().ok())
        .ok_or(PackageError::CacheUnverified)?;
    let mut paths = BTreeSet::new();
    let mut packages = BTreeSet::new();
    let mut signatures = Vec::new();
    let mut bytes = 0_u64;
    let mut files = Vec::new();
    for raw in records.split('\0') {
        let path = Path::new(raw);
        if files.len() >= MAX_FILES
            || !valid_path(path)
            || !roots
                .iter()
                .any(|root| Some(root.as_path()) == path.parent())
            || !paths.insert(path)
        {
            return Err(PackageError::CacheUnverified);
        }
        let base = if let Some(base) = raw.strip_suffix(".sig") {
            signatures.push(Path::new(base));
            base
        } else {
            raw
        };
        let leaf = Path::new(base)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(PackageError::CacheUnverified)?;
        packages.insert(archive_name(leaf)?.to_owned());
        let file = inspect(path)?;
        bytes = bytes
            .checked_add(file.bytes)
            .ok_or(PackageError::CacheUnverified)?;
        files.push(file);
    }
    if expected == 0
        || expected != files.len() - signatures.len()
        || signatures.iter().any(|p| !paths.contains(p))
    {
        return Err(PackageError::CacheUnverified);
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let plan = CacheCleanupPlan {
        keep,
        executable,
        roots,
        packages,
        files,
        archive_count: expected,
        bytes,
    };
    plan.confirmed_args(&plan)?;
    Ok(plan)
}

fn options(roots: &[PathBuf], keep: usize, dry_run: bool) -> Result<Vec<String>, PackageError> {
    let mut args = vec![
        if dry_run { "--dryrun" } else { "--remove" }.to_owned(),
        "--keep".into(),
        keep.to_string(),
        "--nocolor".into(),
    ];
    if dry_run {
        args.extend(["--null".into(), "-vv".into()]);
    }
    for path in roots {
        args.push("--cachedir".to_owned());
        args.push(
            path.to_str()
                .ok_or(PackageError::CacheUnverified)?
                .to_owned(),
        );
    }
    Ok(args)
}

async fn probe(bin: &Path, args: &[String]) -> Result<String, PackageError> {
    let mut command = transaction::probe_command(bin);
    command.args(args);
    let out = run_command_output_bounded_async(
        command,
        PREVIEW_TIMEOUT,
        MAX_OUTPUT,
        "package cache preview",
    )
    .await?;
    if !out.status.success() || !out.stderr.is_empty() {
        return Err(PackageError::CacheUnverified);
    }
    transaction::complete_records(out.stdout, MAX_OUTPUT).map_err(|_| PackageError::CacheUnverified)
}

pub async fn preview_cache_cleanup() -> Result<CacheCleanupPlan, PackageError> {
    CacheCleanupPlan::preview_keeping(CacheCleanupPlan::KEEP).await
}

impl CacheCleanupPlan {
    /// Never offer a complete purge. The reviewed retention follows the receipt
    /// through the second dry run and into the authorized invocation.
    pub async fn preview_keeping(keep: usize) -> Result<Self, PackageError> {
        if !matches!(keep, 2 | 3 | 5) {
            return Err(PackageError::Invalid);
        }
        let executable = resolve_polkit_target("paccache").ok_or(PackageError::CacheToolMissing)?;
        let config = resolve_polkit_target("pacman-conf").ok_or(PackageError::Unavailable)?;
        let configured = probe(&config, &["CacheDir".to_owned()]).await?;
        let roots = tokio::task::spawn_blocking(move || checked_roots(&configured))
            .await
            .map_err(|_| PackageError::CacheUnverified)??;
        let text = probe(&executable, &options(&roots, keep, true)?).await?;
        tokio::task::spawn_blocking(move || parse(keep, executable, roots, &text, read_candidate))
            .await
            .map_err(|_| PackageError::CacheUnverified)?
    }

    pub fn keep(&self) -> usize {
        self.keep
    }

    pub(crate) fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub const KEEP: usize = 2;

    pub fn archive_count(&self) -> usize {
        self.archive_count
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn files(&self) -> impl ExactSizeIterator<Item = (&Path, u64)> {
        self.files.iter().map(|f| (f.path.as_path(), f.bytes))
    }

    fn confirmed_args(&self, refreshed: &Self) -> Result<Vec<String>, PackageError> {
        if self != refreshed {
            return Err(PackageError::Changed);
        }
        let mut args = vec![
            self.executable
                .to_str()
                .ok_or(PackageError::Unavailable)?
                .to_owned(),
        ];
        args.extend(options(&self.roots, self.keep, false)?);
        // paccache re-evaluates its policy after authentication. Restrict any such
        // change to the reviewed packages in the reviewed cache roots.
        args.push("--".into());
        args.extend(self.packages.iter().cloned());
        if args.iter().map(|s| s.len() + 1).sum::<usize>() > MAX_ARGUMENT_BYTES {
            return Err(PackageError::CacheUnverified);
        }
        Ok(args)
    }

    pub async fn apply_via_polkit(self) -> Result<PackageOpOutcome, PackageError> {
        let refreshed = Self::preview_keeping(self.keep).await?;
        let args = self.confirmed_args(&refreshed)?;
        transaction::execute(&args, "paccache removal", "Package cache pruned".to_owned()).await
    }
}

#[cfg(test)]
mod tests;
