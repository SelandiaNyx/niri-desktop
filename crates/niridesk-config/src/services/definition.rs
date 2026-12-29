//! Verify the actual files used by the manager. The review binds both
//! the merged definition and file identities, so replacing the same name
//! with equal text cannot transfer a prior authorization. No unit contents
//! or environment variables are returned or logged.

use super::{READ_LIMIT, ServiceError, Snapshot, Target, drop_ins};
use std::{fs, os::unix::fs::MetadataExt, path::Path};

pub fn verify_source(target: &Target, fragment: &Path, text: &str) -> Result<(), ServiceError> {
    // cat is client-side; a manager with a different search path may resolve a
    // different definition. Require the header path to match its FragmentPath.
    let header = text
        .lines()
        .next()
        .and_then(|s| s.strip_prefix("# "))
        .map(Path::new);
    if header != Some(fragment) {
        return Err(ServiceError::Identity);
    }
    let meta = std::fs::symlink_metadata(fragment).map_err(|_| ServiceError::Identity)?;
    let user_owner =
        target.user && target.package.is_none() && meta.uid() == niridesk_fs::effective_uid();
    if !meta.is_file()
        || (meta.uid() != 0 && !user_owner)
        || (!user_owner && meta.mode() & 0o022 != 0)
    {
        return Err(ServiceError::Identity);
    }
    Ok(())
}

pub fn owner_matches(package: &str, raw: &str) -> bool {
    let mut lines = raw.lines();
    lines.next() == Some(package) && lines.next().is_none()
}

pub(super) fn stamp(m: &fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.uid(),
        m.gid(),
        m.mode(),
        m.len(),
        m.ctime(),
        m.ctime_nsec(),
        m.mtime(),
        m.mtime_nsec()
    )
}

/// Validate from root toward the parent. User-writable directories can
/// redirect even an otherwise root-owned file while the dialog is open.
pub(super) fn directory(path: &Path) -> Result<(u64, u64), ServiceError> {
    if !path.is_absolute() {
        return Err(ServiceError::Identity);
    }
    let mut id = None;
    for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let m = fs::symlink_metadata(dir).map_err(|_| ServiceError::Identity)?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(ServiceError::Identity);
        }
        id = Some((m.dev(), m.ino()));
    }
    id.ok_or(ServiceError::Identity)
}

fn source(path: &Path, user: bool, custom: bool) -> Result<String, ServiceError> {
    let parent = if user && custom {
        None
    } else {
        let raw = path.to_str().ok_or(ServiceError::Identity)?;
        if !raw.starts_with('/')
            || raw[1..]
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(ServiceError::Identity);
        }
        Some(directory(path.parent().ok_or(ServiceError::Identity)?)?)
    };
    let meta = fs::symlink_metadata(path).map_err(|_| ServiceError::Identity)?;
    let local = user && custom && meta.uid() == niridesk_fs::effective_uid();
    if !meta.is_file()
        || meta.len() > READ_LIMIT as u64
        || (!local && (meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.nlink() != 1))
    {
        return Err(ServiceError::Identity);
    }
    Ok(format!("{parent:?}/{}", stamp(&meta)))
}

pub fn source_identity(target: &Target, view: &Snapshot) -> Result<String, ServiceError> {
    let mut evidence = vec![source(
        &view.fragment,
        target.user,
        target.package.is_none(),
    )?];
    if !target.user {
        evidence.push(program_identity(super::SYSTEMCTL)?);
        if target.package.is_some() {
            evidence.push(program_identity(super::PACMAN)?);
        }
    }
    for path in &view.additions {
        if !path.ends_with(".conf") || path.len() > 4096 {
            return Err(ServiceError::Identity);
        }
        evidence.push(source(Path::new(path), false, false)?);
    }
    let normalized = serde_json::to_string(&(&view.fragment, &view.additions, evidence))
        .map_err(|_| ServiceError::Identity)?;
    Ok(crate::proof::content(
        "service-source-v1",
        Some(&normalized),
    ))
}

/// The second identity read closes the file replacement window during cat.
pub fn bind_definition(
    target: &Target,
    view: &mut Snapshot,
    identity: &str,
    text: &str,
) -> Result<(), ServiceError> {
    verify_source(target, &view.fragment, text)?;
    if target.package.is_some() {
        drop_ins::verify(&target.unit, &view.additions, text)?;
    }
    if identity != source_identity(target, view)? {
        return Err(ServiceError::Changed);
    }
    let merged = crate::proof::content("service-definition-v1", Some(text));
    view.digest = crate::proof::content(identity, Some(&merged));
    Ok(())
}

/// Bind the same fixed local executables in both domains. A local PATH
/// wrapper or a replaced binary cannot supply one side of the comparison.
pub fn program_identity(program: &str) -> Result<String, ServiceError> {
    if !matches!(program, super::SYSTEMCTL | super::PACMAN) {
        return Err(ServiceError::Invalid);
    }
    fixed_identity(program)
}

/// Each domain supplies its own closed list of absolute program paths.
/// Keep parent ownership, mode and capability checks identical.
pub(crate) fn fixed_identity(program: &str) -> Result<String, ServiceError> {
    let path = Path::new(program);
    let parent = directory(path.parent().ok_or(ServiceError::Identity)?)?;
    let meta = path.symlink_metadata().map_err(|_| ServiceError::Missing)?;
    if !meta.is_file()
        || meta.uid() != 0
        || meta.gid() != 0
        || meta.nlink() != 1
        || meta.mode() & 0o6022 != 0
        || meta.mode() & 1 == 0
    {
        return Err(ServiceError::Identity);
    }
    let file = fs::File::open(path).map_err(|_| ServiceError::Identity)?;
    let live = file.metadata().map_err(|_| ServiceError::Identity)?;
    if stamp(&live) != stamp(&meta)
        || !matches!(
            rustix::fs::fgetxattr_query(&file, "security.capability"),
            Err(rustix::io::Errno::NODATA | rustix::io::Errno::OPNOTSUPP)
        )
    {
        return Err(ServiceError::Identity);
    }
    Ok(format!("{parent:?}/{}", stamp(&live)))
}
