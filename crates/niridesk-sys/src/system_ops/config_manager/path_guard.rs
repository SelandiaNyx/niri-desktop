//! Resolve catalog entries against their declared base. The installed
//! Niri directory may be a user-owned checkout link. Resolve just that
//! link and bind the document to its destination. Reject every other
//! symlink, including descendants and leaves. No privileged path arguments.

use crate::niri::includes::Installation;
use std::ffi::OsStr;
#[cfg(test)]
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::backups::{has_parent_dir_traversal, is_sensitive_etc_path};
use super::{ConfigCatalogEntry, ConfigCategory, ConfigFilesManager, SystemOpsError};
use crate::fs_safe::{
    effective_uid,
    transaction::{Directory, Snapshot},
};
use niridesk_config::SystemTarget;

pub(super) fn denied() -> SystemOpsError {
    SystemOpsError::PermissionDenied("untrusted configuration path or permissions".into())
}

pub(super) fn changed() -> SystemOpsError {
    SystemOpsError::Io(io::Error::new(
        ErrorKind::AlreadyExists,
        "configuration changed since review",
    ))
}

fn access(error: io::Error) -> SystemOpsError {
    if error.kind() == ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR))
    {
        denied()
    } else {
        error.into()
    }
}

/// Missing parents are created only at commit and only below a verified
/// owner directory. Never chmod an existing parent supplied by the user.
pub(super) fn folder(path: &Path, owner: u32, create: bool) -> io::Result<Option<Directory>> {
    match Directory::open(path, owner) {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if e.kind() == ErrorKind::NotFound && create => {
            let mut missing = Vec::new();
            let mut here = path;
            let mut dir = loop {
                if missing.len() >= 64 {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                missing.push(here.file_name().ok_or(ErrorKind::InvalidInput)?);
                here = here.parent().ok_or(ErrorKind::InvalidInput)?;
                match Directory::open(here, owner) {
                    Ok(result) => break result,
                    Err(e) if e.kind() == ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                }
            };
            for part in missing.into_iter().rev() {
                dir = dir.child(part, true, true)?;
            }
            Ok(Some(dir))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Location {
    pub path: PathBuf,
    pub target: Option<SystemTarget>,
    owner: u32,
    parent: Option<(u64, u64)>,
    // Bind the source, link and real root even if the same files reappear
    // through a newly created symlink with byte-for-byte identical text.
    niri: Option<Installation>,
}

impl Location {
    pub fn key(&self, id: &str) -> String {
        use niridesk_config::proof::scope_key;
        match &self.niri {
            Some(installation) => installation.key(id, &self.path),
            None => scope_key(id, &self.path),
        }
    }

    pub fn verify_installation(&self) -> io::Result<()> {
        if let Some(root) = &self.niri {
            root.verify()?;
        }
        Ok(())
    }

    /// Nested writes can trigger Niri's root watcher. Coordinate with a
    /// display trial even if the target is a different leaf. A config.kdl
    /// edit reuses this same lock for the destination directory.
    pub fn niri_root(&self) -> io::Result<Option<Directory>> {
        let Some(root) = self.niri.as_ref() else {
            return Ok(None);
        };
        root.verify()?;
        Directory::open(root.root(), self.owner).map(Some)
    }

    pub fn verify_member(&self, expected: Option<&Snapshot>) -> io::Result<()> {
        if let Some(root) = &self.niri
            && root
                .member(&self.path, super::MAX_CONFIG_FILE_BYTES)?
                .as_ref()
                != expected
        {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }

    pub fn leaf(&self) -> Result<&OsStr, SystemOpsError> {
        self.path.file_name().ok_or_else(denied)
    }
    pub fn directory(&self, create: bool) -> Result<Option<Directory>, SystemOpsError> {
        self.verify_installation().map_err(access)?;
        // A client never makes a system directory, even if launched by root.
        if self.target.is_some() && create {
            return Err(denied());
        }
        let parent = self.path.parent().ok_or_else(denied)?;
        let dir = folder(parent, self.owner, create).map_err(access)?;
        let identity = dir.as_ref().map(Directory::identity).transpose()?;
        if self.parent != identity && (!create || self.parent.is_some()) {
            return Err(changed());
        }
        Ok(dir)
    }

    pub fn read(&self, limit: usize) -> Result<Option<Snapshot>, SystemOpsError> {
        let Some(dir) = self.directory(false)? else {
            return Ok(None);
        };
        if let Some(root) = &self.niri {
            let member = root.member(&self.path, limit).map_err(access)?;
            dir.verify().map_err(access)?;
            return Ok(member);
        }
        dir.read(self.leaf()?, limit).map_err(access)
    }
}

impl ConfigFilesManager {
    pub(super) fn verify_safe_entry_path(
        &self,
        entry: &ConfigCatalogEntry,
    ) -> Result<Location, SystemOpsError> {
        let root = match entry.category {
            ConfigCategory::ReadOnlySystemEtc => &self.etc_dir,
            ConfigCategory::NiriModules => &self.niri_dir,
            ConfigCategory::DesktopApps if entry.id == "app.bashrc" => &self.home_dir,
            ConfigCategory::DesktopApps => &self.xdg_config_dir,
        };
        // A single structured, Polkit-only target is allowed inside the
        // system unit tree. Keep both the generic catalog and pacnew guard
        // closed to every other unit, including arbitrary sibling fragments.
        let snapper_time = entry.id == SystemTarget::SnapperTimeline.id()
            && entry == &super::snapper_time::entry(self)
            && !is_sensitive_etc_path(root);
        if !root.is_absolute()
            || has_parent_dir_traversal(&entry.path)
            || (is_sensitive_etc_path(&entry.path) && !snapper_time)
        {
            return Err(denied());
        }
        let relative = entry.path.strip_prefix(root).map_err(|_| denied())?;
        if relative.file_name().is_none() {
            return Err(denied());
        }
        let mut path = entry.path.clone();
        let mut target = None;
        let mut niri = None;
        let mut owner = effective_uid();
        if entry.category == ConfigCategory::ReadOnlySystemEtc {
            if self.etc_dir == Path::new("/etc") {
                owner = 0;
            }
            target = SystemTarget::from_id(&entry.id);
            if entry.requires_polkit != target.is_some()
                || entry.read_only == entry.requires_polkit
                || target.is_some_and(|t| Path::new("/etc").join(relative) != Path::new(t.path()))
            {
                return Err(denied());
            }
        } else if entry.requires_polkit {
            return Err(denied());
        } else if entry.category == ConfigCategory::NiriModules {
            let config = root.join("config.kdl");
            let installation = Installation::open(&config).map_err(access)?;
            path = installation.root().join(relative);
            niri = Some(installation);
            if is_sensitive_etc_path(&path) {
                return Err(denied());
            }
        }
        let parent = folder(path.parent().ok_or_else(denied)?, owner, false)
            .map_err(access)?
            .as_ref()
            .map(Directory::identity)
            .transpose()?;
        if path.is_symlink() {
            return Err(denied());
        }
        Ok(Location {
            path,
            owner,
            target,
            parent,
            niri,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::*;
    use crate::system_ops::config_manager::{ConfigCategory, ConfigSyntaxKind};
    use crate::system_ops::create_unique_stage_dir;

    fn make_entry(
        id: &str,
        path: PathBuf,
        read_only: bool,
        requires_polkit: bool,
    ) -> ConfigCatalogEntry {
        ConfigCatalogEntry {
            id: id.to_string(),
            category: ConfigCategory::ReadOnlySystemEtc,
            syntax: ConfigSyntaxKind::IniOrConf,
            path,
            read_only,
            requires_polkit,
            exists: false,
            title_zh: String::new(),
            title_en: String::new(),
            description_zh: String::new(),
            description_en: String::new(),
        }
    }

    #[test]
    fn verify_safe_entry_path_rejects_escaping_and_isolated_symlinks() {
        let stage = create_unique_stage_dir("nd-pg-sym").unwrap();
        let etc_dir = stage.0.join("etc");
        let xdg_dir = stage.0.join("xdg");
        let outside = stage.0.join("outside.conf");
        fs::create_dir_all(etc_dir.join("sysctl.d")).unwrap();
        fs::create_dir_all(xdg_dir.join("environment.d")).unwrap();
        fs::write(&outside, b"secret=1\n").unwrap();

        let escaping = etc_dir.join("sysctl.d/99-escape.conf");
        symlink(&outside, &escaping).unwrap();
        let mgr = ConfigFilesManager::new(stage.0.join("niri"), &xdg_dir, stage.0.join("bak"))
            .with_etc_root(&etc_dir);

        let etc_entry = make_entry("etc.sysctl_escape", escaping, false, true);
        assert!(matches!(
            mgr.verify_safe_entry_path(&etc_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let dangling = etc_dir.join("sysctl.d/99-dangling.conf");
        symlink(stage.0.join("missing.conf"), &dangling).unwrap();
        let dangling_entry = make_entry("etc.sysctl_dangling", dangling, false, true);
        assert!(matches!(
            mgr.verify_safe_entry_path(&dangling_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let iso_link = xdg_dir.join("environment.d/60-niridesk-proxy.conf");
        symlink(&outside, &iso_link).unwrap();
        let mut iso_entry = make_entry("app.niridesk_proxy", iso_link, false, false);
        iso_entry.category = ConfigCategory::DesktopApps;
        assert!(matches!(
            mgr.verify_safe_entry_path(&iso_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let mut iso_outside = make_entry("app.niridesk_proxy", outside.clone(), false, false);
        iso_outside.category = ConfigCategory::DesktopApps;
        assert!(matches!(
            mgr.verify_safe_entry_path(&iso_outside),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Parent directory symlink pointing to sensitive directory (e.g. `sudoers.d`).
        let sens_dir = stage.0.join("sudoers.d");
        fs::create_dir_all(&sens_dir).unwrap();
        let sens_file = sens_dir.join("99-rule");
        fs::write(&sens_file, b"rule\n").unwrap();
        let parent_link = xdg_dir.join("alacritty");
        symlink(&sens_dir, &parent_link).unwrap();
        let mut parent_entry =
            make_entry("app.alacritty", parent_link.join("99-rule"), false, false);
        parent_entry.category = ConfigCategory::DesktopApps;
        assert!(matches!(
            mgr.verify_safe_entry_path(&parent_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }
}
