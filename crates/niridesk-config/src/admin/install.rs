//! Commit one reviewed file under /etc. All path components are fixed by the
//! registry and walked relative to trusted descriptors. The rollback authority
//! lives under /var/lib/niridesk-config, never under the caller's HOME.
//! No requests change live kernel state, restart services or reload swap.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::Path;

use niridesk_config::{
    SystemTarget, bluez,
    history::History,
    kernel_modules::{self, ModulePolicy},
    login_power,
    pacman::{PackageSource, read_public},
    proof::{self, Operation, Request},
    regional, scx, snapper_time,
};
use niridesk_fs::transaction::{Directory, Snapshot, Stamp};

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}
fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

/// The only production construction path. In particular, no env variables
/// or command-line switches may select an alternate root or fake /proc.
pub(super) fn execute(req: &Request, actor: u32, body: Option<String>) -> io::Result<String> {
    let root = Directory::open(Path::new("/"), 0)?;
    let etc = root.child(OsStr::new("etc"), false, false)?;
    let state = root
        .child(OsStr::new("var"), false, false)?
        .child(OsStr::new("lib"), false, false)?
        .child(OsStr::new("niridesk-config"), true, true)?;
    Install {
        etc,
        state,
        #[cfg(test)]
        after_publish: None,
        modules: &|| {
            niridesk_fs::read_string_bounded_strict(
                Path::new("/proc/modules"),
                kernel_modules::MAX_PROC_MODULES_BYTES,
                true,
            )
        },
    }
    .submit(req, actor, body)
}

pub(super) struct Install<'a> {
    pub etc: Directory,
    pub state: Directory,
    pub modules: &'a dyn Fn() -> io::Result<String>,
    // The real helper has no hook, alternate root or callback protocol.
    #[cfg(test)]
    pub after_publish: Option<&'a dyn Fn()>,
}

fn text(image: Option<&Snapshot>) -> io::Result<Option<&str>> {
    image
        .map(|file| {
            // Only public, root-readable data files belong in this protocol.
            // Never broaden another file's permissions or change group ownership.
            if file.stamp.mode != 0o644 || file.stamp.gid != rustix::process::getegid().as_raw() {
                return Err(ErrorKind::PermissionDenied.into());
            }
            std::str::from_utf8(&file.data).map_err(|_| invalid())
        })
        .transpose()
}

fn leaf(target: SystemTarget) -> io::Result<&'static OsStr> {
    Path::new(target.path()).file_name().ok_or_else(invalid)
}

impl Install<'_> {
    fn parent(&self, target: SystemTarget, create: bool) -> io::Result<Directory> {
        let mut dir = None;
        let path = Path::new(target.path())
            .strip_prefix("/etc")
            .map_err(|_| invalid())?;
        for part in path.parent().ok_or_else(invalid)?.iter() {
            dir = Some(
                dir.as_ref()
                    .unwrap_or(&self.etc)
                    .child(part, create, false)?,
            );
        }
        match dir {
            Some(dir) => Ok(dir),
            None => self.etc.reopen(),
        }
    }

    pub(super) fn current(&self, target: SystemTarget) -> io::Result<Option<Snapshot>> {
        if let Some(backend) = scx::Backend::from_target(target) {
            return scx::read_public(&self.etc, rustix::process::getegid().as_raw(), backend)
                .map(Some);
        }
        if matches!(target, SystemTarget::Locale | SystemTarget::Console) {
            return regional::read_public(&self.etc, rustix::process::getegid().as_raw(), target);
        }
        if target == SystemTarget::LoginPower {
            return login_power::read_public(&self.etc, rustix::process::getegid().as_raw());
        }
        if target == SystemTarget::SnapperTimeline {
            return snapper_time::read_public(&self.etc, rustix::process::getegid().as_raw());
        }
        if target == SystemTarget::BluezExperimental {
            return bluez::read_public(&self.etc, rustix::process::getegid().as_raw()).map(Some);
        }
        if target.is_package() {
            return read_public(&self.etc, rustix::process::getegid().as_raw(), target).map(Some);
        }
        match self.parent(target, false) {
            Ok(dir) => dir.read(leaf(target)?, target.limit()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn module_guard(
        &self,
        target: SystemTarget,
        old: Option<&str>,
        new: Option<&str>,
    ) -> io::Result<()> {
        use niridesk_config::camera;
        // Check both directions under the same kernel lock, including
        // undo. Removing a rule must still work if its peer is damaged.
        if target == SystemTarget::CameraBlock {
            if new == Some(camera::BLOCK) && new != old {
                let peer = self.current(SystemTarget::ModulesLoad)?;
                kernel_modules::validate_peer(
                    ModulePolicy::Blacklist,
                    None,
                    Some("blacklist uvcvideo\n"),
                    text(peer.as_ref())?,
                )
                .map_err(|_| invalid())?;
            }
            return Ok(());
        }
        let (policy, other) = match target {
            SystemTarget::ModulesLoad => (ModulePolicy::Load, SystemTarget::Blacklist),
            SystemTarget::Blacklist => (ModulePolicy::Blacklist, SystemTarget::ModulesLoad),
            _ => return Ok(()),
        };
        let additions = policy.additions(old, new).map_err(|_| invalid())?;
        if additions.is_empty() {
            return Ok(());
        }
        if policy == ModulePolicy::Load && additions.iter().any(|name| name == "uvcvideo") {
            let rule = self.current(SystemTarget::CameraBlock)?;
            if !matches!(text(rule.as_ref())?, None | Some(camera::INACTIVE)) {
                return Err(invalid());
            }
        }
        let peer = self.current(other)?;
        kernel_modules::validate_peer(policy, old, new, text(peer.as_ref())?)
            .map_err(|_| invalid())?;
        if policy == ModulePolicy::Blacklist {
            let live = (self.modules)()?;
            kernel_modules::validate_live(old, new, Some(&live)).map_err(|_| invalid())?;
        }
        Ok(())
    }

    pub fn submit(&self, req: &Request, actor: u32, body: Option<String>) -> io::Result<String> {
        self.submit_checked(req, actor, body, &bluez::Service::current)
    }

    // Production always enters through submit() with the real observer.
    // A private callback allows the entire transaction to be exercised
    // against a synthetic installation without an alternate CLI root.
    pub(super) fn submit_checked(
        &self,
        req: &Request,
        actor: u32,
        body: Option<String>,
        observe: &dyn Fn(&Stamp) -> io::Result<bluez::Service>,
    ) -> io::Result<String> {
        self.submit_observed(
            req,
            actor,
            body,
            observe,
            #[cfg(test)]
            Path::new(""),
        )
    }

    pub(super) fn submit_observed(
        &self,
        req: &Request,
        actor: u32,
        body: Option<String>,
        observe: &dyn Fn(&Stamp) -> io::Result<bluez::Service>,
        #[cfg(test)] policy_root: &Path,
    ) -> io::Result<String> {
        // The production binary has no alternate configuration root. A
        // generic test fixture must not accidentally read the host either.
        #[cfg(not(test))]
        let policy_root = Path::new("/");
        let target = req.target;
        let scope = target.id();
        let limit = target.limit();
        let name = leaf(target)?;
        self.etc.verify()?;
        self.state.require_private()?;
        // Interdependent policies share a lock per domain. The two
        // package files must not race one another during approval.
        let group = match target {
            SystemTarget::Blacklist | SystemTarget::ModulesLoad | SystemTarget::CameraBlock => {
                Some("kernel")
            }
            t if t.is_package() => Some("pacman"),
            t if scx::Backend::from_target(t).is_some() => Some("sched-ext"),
            _ => None,
        }
        .map(|name| self.state.child(OsStr::new(name), true, true))
        .transpose()?;
        let _pair = group.as_ref().map(Directory::lock).transpose()?;
        let state = self.state.child(OsStr::new(scope), true, true)?;
        let history = History::begin(&state, scope, actor, &req.base)?;

        // Read after authorization, compare the exact original inode, mode,
        // timestamps and bytes, then revalidate both sides independently.
        let current = self.current(target)?;
        let consumer = |image: Option<&Snapshot>| -> io::Result<Option<PackageSource>> {
            PackageSource::inspect(
                target,
                &self.etc,
                rustix::process::getegid().as_raw(),
                image,
            )
            .transpose()
            .map_err(|_| invalid())
        };
        let service = |image: Option<&Snapshot>| -> io::Result<Option<bluez::Service>> {
            if target != SystemTarget::BluezExperimental {
                return Ok(None);
            }
            let file = image.ok_or_else(invalid)?;
            if self.current(target)?.as_ref() != Some(file) {
                return Err(changed());
            }
            observe(&file.stamp).map(Some)
        };
        let policy = |image: Option<&Snapshot>| -> io::Result<Option<login_power::Context>> {
            if target != SystemTarget::LoginPower {
                return Ok(None);
            }
            login_power::Context::inspect(
                policy_root,
                niridesk_fs::effective_uid(),
                rustix::process::getegid().as_raw(),
                image,
            )
            .map(Some)
        };
        let scheduler = |image: Option<&Snapshot>| -> io::Result<Option<scx::Context>> {
            let Some(backend) = scx::Backend::from_target(target) else {
                return Ok(None);
            };
            scx::Context::inspect(
                policy_root,
                niridesk_fs::effective_uid(),
                rustix::process::getegid().as_raw(),
                backend,
                image.ok_or_else(invalid)?,
            )
            .map(Some)
        };
        let regional_sources = || {
            regional::Context::observe(
                policy_root,
                niridesk_fs::effective_uid(),
                rustix::process::getegid().as_raw(),
                target,
            )
        };
        let regional = regional_sources();
        // The same timer reset can silently remove another writer's calendar
        // or monotonic trigger. Recheck its complete provenance on both sides
        // of the file exchange, including authenticated undo.
        let timeline_sources =
            |image: Option<&Snapshot>| -> io::Result<Option<snapper_time::Context>> {
                if target != SystemTarget::SnapperTimeline {
                    return Ok(None);
                }
                snapper_time::Context::inspect(
                    policy_root,
                    niridesk_fs::effective_uid(),
                    rustix::process::getegid().as_raw(),
                    image,
                )
                .map(Some)
            };
        let timeline = timeline_sources(current.as_ref())?;
        let scx = scheduler(current.as_ref())?;
        let login = policy(current.as_ref())?;
        let bluez = service(current.as_ref())?;
        let source = consumer(current.as_ref())?;
        let version = |image: Option<&Snapshot>| -> io::Result<String> {
            if let Some(ctx) = &timeline {
                return Ok(ctx.version(image));
            }
            if let Some(ctx) = &regional {
                return Ok(ctx.version(image));
            }
            if let Some(ctx) = &scx {
                return Ok(ctx.version(image.ok_or_else(invalid)?));
            }
            if let Some(ctx) = &login {
                return Ok(ctx.version(image));
            }
            if let Some(daemon) = &bluez {
                return Ok(daemon.version(image.ok_or_else(invalid)?));
            }
            match source.as_ref() {
                Some(ctx) => Ok(ctx.version(image.ok_or_else(invalid)?)),
                None => Ok(proof::version(scope, image)),
            }
        };
        if version(current.as_ref())? != req.base {
            return Err(changed());
        }
        let original = text(current.as_ref())?;
        let desired = match (req.operation, body.as_deref()) {
            (Operation::Save, Some(proposed)) => Some(proposed),
            (Operation::Undo, None) => history.undo(&req.nonce).map_err(|_| changed())?.original(),
            _ => return Err(invalid()),
        };
        if original == desired || proof::content(scope, desired) != req.desired {
            return Err(changed());
        }
        target.validate(original, desired).map_err(|_| invalid())?;
        if let Some(ctx) = &regional {
            ctx.check(original, desired, req.operation)
                .map_err(|_| invalid())?;
        }
        if let Some(ctx) = &login {
            ctx.check(original, desired, req.operation)
                .map_err(|_| invalid())?;
        }
        if let Some(ctx) = &scx {
            ctx.check(original, desired, req.operation)
                .map_err(|_| invalid())?;
        }
        // Re-commenting a field is only allowed via the authenticated
        // inverse of the template->enabled operation, never a raw Save.
        if bluez.is_some()
            && req.operation == Operation::Save
            && bluez::render(original.ok_or_else(invalid)?).ok().as_deref() != desired
        {
            return Err(invalid());
        }
        let desired = desired.map(str::to_owned);
        let journal = history.prepare(req.operation, &req.nonce, original)?;
        let parent = self.parent(
            target,
            desired.is_some() && bluez.is_none() && scx.is_none(),
        )?;
        let guard = parent.lock()?;
        self.module_guard(target, original, desired.as_deref())?;
        if consumer(current.as_ref())? != source
            || service(current.as_ref())? != bluez
            || policy(current.as_ref())? != login
            || regional_sources() != regional
            || timeline_sources(current.as_ref())? != timeline
            || scheduler(current.as_ref())? != scx
        {
            return Err(changed());
        }
        let after = guard.replace(
            name,
            limit,
            current.as_ref(),
            desired.as_ref().map(|s| (s.as_bytes(), 0o644)),
            |value| {
                // A changed peer invalidates either write, even when the
                // target matched. An error here rolls the exchange back.
                #[cfg(test)]
                if let Some(observe) = self.after_publish {
                    observe()
                }
                if text(value)? != desired.as_deref()
                    || consumer(value)? != source
                    || service(value)? != bluez
                    || policy(value)? != login
                    || regional_sources() != regional
                    || timeline_sources(value)? != timeline
                    || scheduler(value)? != scx
                {
                    return Err(changed());
                }
                journal.complete(&version(value)?)
            },
        )?;
        version(after.as_ref())
    }
}
