//! A verified boot entry is distinct from passive GRUB/BLS or installed
//! kernel inventory. User and administrator snapshots are independent.
//! A failed or ambiguous response never authorizes a retry, and an undo
//! must still identify the same boot, loader, volume, menu and assets.

use super::probe::{self, BootKernelStatus, BootloaderKind, GrubSelection, InstalledKernelEntry};
use crate::{
    fs_safe::{effective_uid, transaction::Directory},
    polkit::{self, PkexecError},
};
use niridesk_config::{
    boot::{self, Entry, Image, Request, SCOPE},
    history::{self, History},
    proof::{self, Operation},
};
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootIssue {
    Evidence(boot::Issue),
    Grub(GrubSelection),
    NoHelper,
    NoBackup,
    Unavailable,
    Changed,
    Busy,
    Cancelled,
    Denied,
    Unconfirmed,
}
use BootIssue::*;

#[derive(Clone)]
struct Session {
    path: PathBuf,
    identity: (u64, u64),
}

#[derive(Clone, PartialEq, Eq)]
struct Inverse {
    saved: Option<String>,
    nonce: String,
    seal: String,
}
impl Session {
    fn open() -> io::Result<Self> {
        let uid = effective_uid();
        let path = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
        let base = Directory::open(&path, uid)?;
        base.require_private()?;
        Ok(Self {
            path,
            identity: base.identity()?,
        })
    }
    fn directory(&self, create: bool) -> io::Result<Directory> {
        let base = Directory::open(&self.path, effective_uid())?;
        base.require_private()?;
        if base.identity()? != self.identity {
            return Err(ErrorKind::AlreadyExists.into());
        }
        base.child("niridesk".as_ref(), create, true)?
            .child(SCOPE.as_ref(), create, true)
    }
    fn inverse(&self, image: &Image) -> io::Result<Option<Inverse>> {
        let dir = match self.directory(false) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(record) = history::latest(&dir, SCOPE, effective_uid(), &image.version())? else {
            return Ok(None);
        };
        let (seal, saved) = record
            .original()
            .and_then(|old| boot::decode_backup(image, old))
            .ok_or(ErrorKind::InvalidData)?;
        Ok(Some(Inverse {
            saved: saved.map(str::to_owned),
            nonce: record.nonce().to_owned(),
            seal: seal.to_owned(),
        }))
    }
}

#[derive(Clone)]
struct Control {
    base: Image,
    session: Session,
    inverse: Option<Inverse>,
}

#[derive(Clone)]
pub struct BootMenu {
    status: BootKernelStatus,
    control: Result<Control, BootIssue>,
}

impl BootMenu {
    pub fn status(&self) -> &BootKernelStatus {
        &self.status
    }
    pub fn issue(&self) -> Option<BootIssue> {
        self.control.as_ref().err().copied()
    }
    pub fn can_undo(&self) -> bool {
        self.control.as_ref().is_ok_and(|c| c.inverse.is_some())
    }

    /// A display row supplies only an exact selector into the original,
    /// unmodified evidence. UI strings never become command arguments.
    pub async fn prepare(&self, id: &str) -> Result<BootChange, BootIssue> {
        self.review(Some(id.to_owned())).await
    }
    pub async fn prepare_undo(&self) -> Result<BootChange, BootIssue> {
        self.review(None).await
    }
    async fn review(&self, id: Option<String>) -> Result<BootChange, BootIssue> {
        let control = self.control.clone()?;
        tokio::task::spawn_blocking(move || control.prepare(id))
            .await
            .map_err(|_| Unavailable)?
    }
}

fn authorize(
    status: &mut BootKernelStatus,
    selection: Option<GrubSelection>,
) -> Result<Control, BootIssue> {
    if let Some(how) = selection {
        return Err(Grub(how));
    }
    let base = boot::observe().map_err(Evidence)?;
    status.bootloader = BootloaderKind::SystemdBoot;
    status.grub_default_entry = None;
    status.installed_kernels = base
        .entries()
        .iter()
        .map(|entry| {
            let title = match &entry.version {
                Some(v) => format!("{} ({v})", entry.title),
                None => entry.title.clone(),
            };
            InstalledKernelEntry {
                id: entry.id.clone(),
                display_name: title,
                is_running: entry.id == base.selected(),
                is_default: entry.id == base.effective(),
                vmlinuz_path: Path::new(base.root()).join(entry.linux.trim_start_matches('/')),
            }
        })
        .collect();
    if !polkit::config_helper_available() {
        return Err(NoHelper);
    }
    let session = Session::open().map_err(|_| NoBackup)?;
    let inverse = session.inverse(&base).map_err(|_| NoBackup)?;
    Ok(Control {
        base,
        session,
        inverse,
    })
}

pub async fn read_boot_menu() -> Result<BootMenu, BootIssue> {
    tokio::task::spawn_blocking(|| {
        let (mut status, selection) = probe::local_inventory();
        let control = authorize(&mut status, selection);
        BootMenu { status, control }
    })
    .await
    .map_err(|_| Unavailable)
}

pub struct BootChange {
    control: Control,
    value: Option<String>,
    target: Entry,
    nonce: String,
    seal: String,
    operation: Operation,
}

impl Control {
    fn prepare(self, id: Option<String>) -> Result<BootChange, BootIssue> {
        let (operation, value, nonce) = match id {
            Some(id) => (
                Operation::Save,
                Some(id),
                proof::new_nonce().map_err(|_| NoBackup)?,
            ),
            None => {
                let stored = self
                    .session
                    .inverse(&self.base)
                    .map_err(|_| Changed)?
                    .ok_or(Changed)?;
                if self.inverse.as_ref() != Some(&stored) {
                    return Err(Changed);
                }
                (Operation::Undo, stored.saved, stored.nonce)
            }
        };
        let target = self.base.resolve(value.as_deref()).ok_or(Changed)?.clone();
        if target.id == self.base.effective() || boot::observe().map_err(|_| Changed)? != self.base
        {
            return Err(Changed);
        }
        let seal = self.base.seal().map_err(Evidence)?;
        if operation == Operation::Undo && !self.inverse.as_ref().is_some_and(|v| v.seal == seal) {
            return Err(Changed);
        }
        if boot::observe().map_err(|_| Changed)? != self.base {
            return Err(Changed);
        }
        Ok(BootChange {
            control: self,
            value,
            target,
            nonce,
            seal,
            operation,
        })
    }
}

impl BootChange {
    pub fn original(&self) -> &str {
        self.control.base.effective()
    }
    pub fn volume(&self) -> &str {
        self.control.base.root()
    }
    pub fn overrides_file_default(&self) -> bool {
        self.control.base.saved().is_none()
    }
    pub fn target(&self) -> &Entry {
        &self.target
    }
    pub fn restores_file_default(&self) -> bool {
        self.value.is_none()
    }
    pub fn undo(&self) -> bool {
        self.operation == Operation::Undo
    }

    /// The root helper rechecks the complete evidence after Polkit. No
    /// attempt to mutate or compensate a second time on command failure.
    pub async fn apply(self) -> Result<(), BootIssue> {
        static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = WRITER.try_lock().map_err(|_| Busy)?;
        let base = &self.control.base;
        let version = base.version();
        let store = self.control.session.directory(true).map_err(|_| NoBackup)?;
        let history = History::begin(&store, SCOPE, effective_uid(), &version).map_err(|_| Busy)?;
        let desired = self.value.as_deref();
        if self.undo() {
            let undo = history.undo(&self.nonce).map_err(|_| Changed)?;
            if undo.original().and_then(|s| boot::decode_backup(base, s))
                != Some((&self.seal, desired))
            {
                return Err(Changed);
            }
        }
        if &verified(&self.seal).await.map_err(|_| Changed)? != base {
            return Err(Changed);
        }
        let original = boot::backup(base, &self.seal);
        let prepared = history
            .prepare(self.operation, &self.nonce, Some(&original))
            .map_err(|_| NoBackup)?;
        store.verify().map_err(|_| Changed)?;
        let request = Request {
            operation: self.operation,
            base: version,
            desired: base.goal(desired),
            nonce: self.nonce,
            seal: self.seal,
            issued: Request::tick(),
        };
        let installed = polkit::apply_boot(&request).await.map_err(authorization)?;
        let after = verified(&request.seal).await?;
        if !base.confirms(&after, desired) || installed != after.version() {
            return Err(Unconfirmed);
        }
        store.verify().map_err(|_| Unconfirmed)?;
        prepared.complete(&installed).map_err(|_| Unconfirmed)
    }
}

async fn verified(seal: &str) -> Result<Image, BootIssue> {
    let expected = seal.to_owned();
    tokio::task::spawn_blocking(move || {
        let image = boot::observe().map_err(|_| Unconfirmed)?;
        if image.seal().map_err(|_| Unconfirmed)? != expected
            || boot::observe().map_err(|_| Unconfirmed)? != image
        {
            return Err(Unconfirmed);
        }
        Ok(image)
    })
    .await
    .map_err(|_| Unconfirmed)?
}

fn authorization(error: PkexecError) -> BootIssue {
    match error {
        PkexecError::NotFound => NoHelper,
        PkexecError::Dismissed => Cancelled,
        PkexecError::AuthOrExecFailed(_) | PkexecError::CommandFailed { code: 5, .. } => Denied,
        PkexecError::CommandFailed { code: 4, .. } => Changed,
        PkexecError::CommandFailed { code: 2, .. } => Unavailable,
        _ => Unconfirmed,
    }
}

#[cfg(test)]
#[path = "selection_tests.rs"]
mod tests;
