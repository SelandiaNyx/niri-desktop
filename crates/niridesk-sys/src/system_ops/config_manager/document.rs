//! Immutable, sendable editor baselines. Bind an entry to its real parent,
//! owner, complete bytes and committed inverse. Loading a document never
//! creates directories, opens an authorization prompt or rewrites backups.
//! The raw environment editor shares its transaction with the two settings cards.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::fs_safe::{
    self,
    transaction::{Directory, Snapshot},
};
use crate::net_advanced::environment_file::{Kind, Snapshot as Environment};
use crate::niri::{
    includes::Tree,
    raw_editor::{Graph, Plan},
    reviewed_leaf,
};
use niridesk_config::{
    SystemTarget, bluez,
    history::{self, Receipt},
    login_power,
    pacman::{self, MirrorIssue, PackageSource, SourceIssue},
    proof, regional, scx,
};

use super::{
    ConfigCatalogEntry, ConfigFilesManager, MAX_CONFIG_FILE_BYTES, SystemOpsError,
    path_guard::{Location, changed, denied, folder},
};

/// No public constructor, path setter, Debug or serde. UI callbacks may
/// clone this handle without copying configuration text or exposing secrets.
#[derive(Clone)]
pub struct ConfigDocument(pub(super) Arc<Baseline>, pub(super) Option<Arc<Plan>>);

pub(super) struct Baseline {
    pub entry: ConfigCatalogEntry,
    pub location: Location,
    pub niri: Option<(Tree, PathBuf)>,
    pub peers: Option<Graph>,
    pub backups_root: PathBuf,
    pub image: Option<Snapshot>,
    pub environment: Option<Environment>,
    pub bluetooth: Option<bluez::Service>,
    pub login: Option<login_power::Context>,
    pub regional: Option<regional::Context>,
    pub scx: Option<scx::Context>,
    pub package_source: Option<Result<PackageSource, SourceIssue>>,
    pub undo: Option<Receipt>,
    pub scope: String,
    pub version: String,
    pub key: String,
    text: String,
}

impl ConfigDocument {
    /// A raw proposal may introduce new includes. This private pin is
    /// immutable and never changes the identity of the original document.
    pub(crate) fn pin_raw(&self, proposal: Arc<Plan>) -> Self {
        Self(self.0.clone(), Some(proposal))
    }
    pub(crate) fn mirror_source(&self) -> Result<&PackageSource, MirrorIssue> {
        match &self.0.package_source {
            Some(Ok(source))
                if self.entry().id == niridesk_config::SystemTarget::Mirrorlist.id() =>
            {
                Ok(source)
            }
            Some(Err(SourceIssue::Mirror(issue))) => Err(*issue),
            _ => Err(MirrorIssue::UnsafeFile),
        }
    }
    /// Structured editors require an included leaf. A dormant, non-leaf
    /// or malformed document can still be inspected in the raw editor.
    pub(crate) fn niri_leaf(&self) -> Option<(&Tree, &Path)> {
        self.0
            .niri
            .as_ref()
            .map(|(tree, path)| (tree, path.as_path()))
    }

    pub fn entry(&self) -> &ConfigCatalogEntry {
        &self.0.entry
    }
    pub fn text(&self) -> &str {
        &self.0.text
    }
    pub fn exists(&self) -> bool {
        self.0.image.is_some()
    }
    pub fn can_undo(&self) -> bool {
        self.undo_text().is_some()
    }
    /// Outer None: no verified inverse. Inner None: restore absence.
    pub fn undo_text(&self) -> Option<Option<&str>> {
        if self.entry().read_only {
            return None;
        }
        if let Some(env) = &self.0.environment {
            return env.undo_text();
        }
        self.0.undo.as_ref().map(Receipt::original)
    }
    pub(super) fn content(&self) -> Option<&str> {
        self.exists().then(|| self.text())
    }

    /// Byte-equivalent replacement, changed ownership and a different undo
    /// record all require a fresh review. Do not duplicate partial checks in
    /// widgets that cannot see the backing inode or state directory.
    pub fn same_revision(&self, other: &Self) -> bool {
        self.check(other).is_ok()
    }

    pub(super) fn check(&self, other: &Self) -> Result<(), SystemOpsError> {
        let old = &self.0;
        let now = &other.0;
        if old.entry != now.entry
            || old.location != now.location
            || old.niri != now.niri
            || old.peers != now.peers
            || old.backups_root != now.backups_root
            || old.version != now.version
            || old.scope != now.scope
            || old.image != now.image
            || old.undo != now.undo
            || old.environment != now.environment
            || old.bluetooth != now.bluetooth
            || old.login != now.login
            || old.regional != now.regional
            || old.scx != now.scx
            || old.package_source != now.package_source
        {
            return Err(changed());
        }
        Ok(())
    }
}

fn env_for(entry: &ConfigCatalogEntry, base: &Path) -> Result<Option<Environment>, SystemOpsError> {
    let kind = match entry.id.as_str() {
        "app.niridesk_proxy" => Kind::Proxy,
        "app.niridesk_user_env" => Kind::Variables,
        _ => return Ok(None),
    };
    let env =
        if fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config").is_ok_and(|p| p == base) {
            Environment::load(kind)?
        } else {
            Environment::at(kind, &entry.path)?
        };
    if env.path() != entry.path {
        return Err(denied());
    }
    Ok(Some(env))
}

impl ConfigFilesManager {
    pub(super) fn journal(&self, key: &str, create: bool) -> io::Result<Option<Directory>> {
        if !proof::is_token(key) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let Some(root) = folder(&self.backups_root, fs_safe::effective_uid(), create)? else {
            return Ok(None);
        };
        let open = || {
            root.child("documents".as_ref(), create, true)?
                .child(key.as_ref(), create, true)
        };
        match open() {
            Ok(dir) => Ok(Some(dir)),
            Err(e) if e.kind() == ErrorKind::NotFound && !create => Ok(None),
            Err(e) => Err(e),
        }
    }

    // Bind catalog metadata and document reads to the same trusted root.
    // Real /etc is always root:root. Test roots have no write authority.
    pub(super) fn package_root(&self) -> io::Result<(Directory, u32)> {
        let (uid, gid) = if self.etc_dir == Path::new("/etc") {
            (0, 0)
        } else {
            (
                fs_safe::effective_uid(),
                rustix::process::getegid().as_raw(),
            )
        };
        let etc = Directory::open(&self.etc_dir, uid)?;
        Ok((etc, gid))
    }

    pub fn open_document(&self, spec_id: &str) -> Result<ConfigDocument, SystemOpsError> {
        self.open_entry(self.find_entry(spec_id)?)
    }

    // Dedicated targets are never added to general discovery, raw
    // editors, archive export or bulk refresh. Only typed reviews open them.
    pub(super) fn open_reviewed(&self, id: &str) -> Result<ConfigDocument, SystemOpsError> {
        if id == SystemTarget::BluezExperimental.id() {
            self.open_entry(super::bluez_experimental::entry(self))
        } else if let Some(backend) = SystemTarget::from_id(id).and_then(scx::Backend::from_target)
        {
            self.open_entry(super::scx_policy::entry(self, backend))
        } else if id == SystemTarget::LoginPower.id() {
            self.open_entry(super::login_power::entry(self))
        } else if id == SystemTarget::SnapperTimeline.id() {
            self.open_entry(super::snapper_time::entry(self))
        } else {
            self.open_document(id)
        }
    }

    fn open_entry(&self, mut entry: ConfigCatalogEntry) -> Result<ConfigDocument, SystemOpsError> {
        let location = self.verify_safe_entry_path(&entry)?;
        let limit = location.target.map_or(MAX_CONFIG_FILE_BYTES, |t| t.limit());
        // Never create either package file. The shared openat2 guard
        // rejects a private, redirected or mounted file before reading.
        let package = location
            .target
            .filter(|t| t.is_package())
            .map(|t| self.package_root().map(|(etc, gid)| (t, etc, gid)))
            .transpose()?;
        let image = if let Some((target, etc, gid)) = &package {
            match pacman::read_public(etc, *gid, *target) {
                Ok(file) => Some(file),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e)
                    if e.get_ref()
                        .is_some_and(|inner| inner.is::<pacman::PrivateFields>()) =>
                {
                    return Err(SystemOpsError::PermissionDenied(
                        "package-private-fields".into(),
                    ));
                }
                Err(_) => return Err(denied()),
            }
        } else if let Some(backend) = location.target.and_then(scx::Backend::from_target) {
            let (etc, gid) = self.package_root()?;
            Some(scx::read_public(&etc, gid, backend)?)
        } else if let Some(target @ (SystemTarget::Locale | SystemTarget::Console)) =
            location.target
        {
            let (etc, gid) = self.package_root()?;
            regional::read_public(&etc, gid, target)?
        } else if location.target == Some(SystemTarget::LoginPower) {
            let (etc, gid) = self.package_root()?;
            login_power::read_public(&etc, gid)?
        } else if location.target == Some(SystemTarget::SnapperTimeline) {
            let (etc, gid) = self.package_root()?;
            niridesk_config::snapper_time::read_public(&etc, gid)?
        } else if location.target == Some(SystemTarget::BluezExperimental) {
            let (etc, gid) = self.package_root()?;
            Some(bluez::read_public(&etc, gid)?)
        } else {
            location.read(limit)?
        };
        entry.exists = image.is_some();
        let text = image
            .as_ref()
            .map(|file| std::str::from_utf8(&file.data))
            .transpose()
            .map_err(|_| SystemOpsError::Validation("expected a UTF-8 file".into()))?
            .unwrap_or_default()
            .to_owned();
        if text.contains('\0') {
            return Err(SystemOpsError::Validation("binary configuration".into()));
        }
        let niri = match reviewed_leaf::capture(
            &self.niri_dir.join("config.kdl"),
            &entry.id,
            image.as_ref(),
        ) {
            Ok(leaf) => leaf,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => return Err(changed()),
            Err(_) => None,
        };
        // Include roots, non-leaves and dormant modules do not confer
        // structured-edit authority. Retain their peer revisions for the
        // raw editor without making a damaged file impossible to inspect.
        let peers = if entry.category == super::ConfigCategory::NiriModules && niri.is_none() {
            Graph::before(
                &self.niri_dir.join("config.kdl"),
                &entry.path,
                entry.exists.then_some(text.as_str()),
            )
            .ok()
        } else {
            None
        };
        location.verify_installation().map_err(|_| changed())?;
        let key = location.key(&entry.id);
        let scope = location
            .target
            .map_or_else(|| key.clone(), |target| target.id().to_owned());
        // Each edit and its inverse bind the relevant peer. A direct
        // pacman.conf without Include has no dependency on the mirror list.
        let package_source = package.as_ref().and_then(|(target, etc, gid)| {
            PackageSource::inspect(*target, etc, *gid, image.as_ref())
        });
        let bluetooth = if location.target == Some(SystemTarget::BluezExperimental) {
            let service = self.bluetooth_source(image.as_ref().ok_or_else(denied)?);
            if service.is_none() {
                entry.read_only = true;
                entry.requires_polkit = false;
            }
            service
        } else {
            None
        };
        let login = (location.target == Some(SystemTarget::LoginPower))
            .then(|| self.login_sources(image.as_ref()))
            .transpose()?;
        let scx = location
            .target
            .and_then(scx::Backend::from_target)
            .map(|backend| self.scx_sources(backend, image.as_ref().ok_or(ErrorKind::InvalidData)?))
            .transpose()?;
        let regional = location.target.and_then(|t| self.regional_context(t));
        if let Some(ctx) = &regional
            && !ctx.writable(&text)
        {
            // A missing font catalog cannot disable installed keymaps.
            // An ambiguous file can be inspected but cannot be rewritten.
            entry.read_only = true;
            entry.requires_polkit = false;
        }
        let version = match (&package_source, &image) {
            _ if location.target == Some(SystemTarget::SnapperTimeline) => self
                .snapper_sources(image.as_ref())?
                .version(image.as_ref()),
            _ if let Some(context) = &regional => context.version(image.as_ref()),
            (_, Some(file)) if let Some(context) = &scx => context.version(file),
            _ if let Some(policy) = &login => policy.version(image.as_ref()),
            (Some(Ok(source)), Some(file)) => source.version(file),
            (_, Some(file)) if let Some(service) = &bluetooth => service.version(file),
            _ => proof::version(&scope, image.as_ref()),
        };
        if matches!(package_source, Some(Err(_))) {
            entry.read_only = true;
            entry.requires_polkit = false;
        }
        // A familiar filename or comment cannot prove ownership of a
        // user-edited audio fragment. It remains available for inspection.
        if entry.exists && !crate::audio_guard::allowed_audio_content(&entry.id, Some(&text)) {
            entry.read_only = true;
        }
        // A local kmod fragment can contain additional commands. Even an
        // empty file is a customization if it is not our published payload.
        if location.target == Some(niridesk_config::SystemTarget::CameraBlock)
            && entry.exists
            && !niridesk_config::camera::owned(&text)
        {
            entry.read_only = true;
            entry.requires_polkit = false;
        }

        // The privileged writer never operates on secrets, changes mode
        // or sends private content back to the calling user. An atypical
        // but readable system file is still useful for inspection.
        if location.target.is_some()
            && self.etc_dir == Path::new("/etc")
            && image
                .as_ref()
                .is_some_and(|s| s.stamp.mode != 0o644 || s.stamp.gid != 0)
        {
            entry.read_only = true;
            entry.requires_polkit = false;
        }
        let environment = env_for(&entry, &self.xdg_config_dir)?;
        if let Some(env) = &environment
            && (env.exists() != entry.exists || env.text() != text)
        {
            return Err(changed());
        }
        let undo = if environment.is_some() || entry.read_only {
            None
        } else {
            // A missing or corrupt journal cannot block read-only access to
            // the file. Save checks it again strictly under the private lock.
            self.journal(&key, false).ok().flatten().and_then(|dir| {
                history::latest(&dir, &scope, fs_safe::effective_uid(), &version)
                    .ok()
                    .flatten()
                    // Local history is preview material, not trusted source.
                    // Reject injected secrets or an unrelated prior payload
                    // before exposing the inverse to the raw editor.
                    .filter(|receipt| {
                        if let Some(ctx) = &regional {
                            return ctx
                                .check(
                                    image.as_ref().map(|_| text.as_str()),
                                    receipt.original(),
                                    proof::Operation::Undo,
                                )
                                .is_ok();
                        }
                        location
                            .target
                            .filter(|t| {
                                t.is_package()
                                    || scx::Backend::from_target(*t).is_some()
                                    || matches!(
                                        t,
                                        SystemTarget::BluezExperimental
                                            | SystemTarget::LoginPower
                                            | SystemTarget::SnapperTimeline
                                            | SystemTarget::CameraBlock
                                    )
                            })
                            .is_none_or(|target| {
                                target
                                    .validate(
                                        image.as_ref().map(|_| text.as_str()),
                                        receipt.original(),
                                    )
                                    .is_ok()
                            })
                    })
            })
        };
        Ok(ConfigDocument(
            Arc::new(Baseline {
                entry,
                location,
                niri,
                peers,
                backups_root: self.backups_root.clone(),
                image,
                environment,
                package_source,
                bluetooth,
                login,
                regional,
                scx,
                undo,
                scope,
                version,
                key,
                text,
            }),
            None,
        ))
    }
}
