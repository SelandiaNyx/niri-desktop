//! Discover removable media using cached kernel evidence. A drive name
//! or display label alone can never authorize an operation. Only a fresh
//! review can request a mount or an unmount, never an eject or power-off.

use super::mounts::Mount;
use super::*;
use StorageIssue::*;
use std::collections::BTreeSet;
use std::fs;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovableQuery {
    pub(super) pin: BlockIdentity,
    pub(super) expected: Option<Mount>,
}

/// Only one explicit action on the selected filesystem. The daemon's
/// own policy agent may request authorization, never a forced unmount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAction {
    MountReadOnly,
    MountReadWrite,
    Unmount,
}

pub struct RemovableReview {
    query: RemovableQuery,
    evidence: udisks::Evidence,
}

impl RemovableDriveInfo {
    pub fn query(&self) -> Option<RemovableQuery> {
        let query = self.query.as_ref()?;
        (self.removable
            && self.block_device.strip_prefix("/dev/") == Some(query.pin.name())
            && self.size_bytes == query.pin.bytes()
            && self.mountpoint.as_deref() == query.expected.as_ref().and_then(|m| m.point.to_str()))
        .then(|| query.clone())
    }
}

pub(super) fn media_path(path: &Path) -> bool {
    // Unmounting an arbitrary path on an otherwise external drive could
    // tear down the operating system itself. Confine this control to
    // dedicated removable-media directories, even when UDisks disagrees.
    ["/run/media", "/media"].iter().any(|base| {
        path.strip_prefix(base).is_ok_and(|rest| {
            !rest.as_os_str().is_empty()
                && rest
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
        })
    }) && path.to_str().is_some_and(|s| {
        !s.contains('\u{fffd}')
            && !s
                .chars()
                .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
    })
}

pub(super) fn selected<'a>(
    rows: &'a [Mount],
    name: &str,
    number: u64,
) -> Result<Option<&'a Mount>, StorageIssue> {
    let dev = (libc::major(number), libc::minor(number));
    let source = format!("/dev/{name}");
    let mut found = None;
    for row in rows
        .iter()
        .filter(|row| row.dev == dev || row.source.as_ref() == Some(&source))
    {
        if found.is_some()
            || !media_path(&row.point)
            || !mounts::unique(rows, &row.point)
            || rows
                .iter()
                .any(|other| other.id != row.id && other.point.starts_with(&row.point))
            || row.source.as_ref() != Some(&source)
            || row.dev != dev && !matches!(row.kind.as_str(), "btrfs" | "fuseblk")
        {
            return Err(Protected);
        }
        found = Some(row);
    }
    Ok(found)
}

pub(super) fn inventory(
    root: &Path,
    rows: Option<&[Mount]>,
    capture: impl Fn(&str) -> Option<BlockIdentity>,
) -> Option<Vec<RemovableDriveInfo>> {
    let mut pins = Vec::new();
    let mut partitioned = BTreeSet::new();
    for (i, item) in fs::read_dir(root).ok()?.enumerate() {
        if i >= 2048 {
            return None;
        }
        let name = item.ok()?.file_name();
        let Some(pin) = name.to_str().and_then(&capture) else {
            continue;
        };
        if !pin.removable() {
            continue;
        }
        if !pin.is_disk() {
            partitioned.insert(pin.parent_disk().to_owned());
        }
        pins.push(pin);
    }
    pins.sort_by(|a, b| a.name().cmp(b.name()));
    let mut drives = Vec::new();
    for pin in pins {
        if pin.is_disk() && partitioned.contains(pin.parent_disk()) {
            continue;
        }
        if drives.len() >= 128 {
            return None;
        }
        let block_device = format!("/dev/{}", pin.name());
        let active = rows.and_then(|table| selected(table, pin.name(), pin.number()).ok());
        let mount = active.flatten();
        let size_bytes = pin.bytes();
        let query = active.map(|_| RemovableQuery {
            pin,
            expected: mount.cloned(),
        });
        drives.push(RemovableDriveInfo {
            label: block_device.clone(),
            block_device,
            fstype: mount.map(|row| row.kind.clone()).unwrap_or_default(),
            size_bytes,
            mountpoint: mount.and_then(|row| row.point.to_str().map(str::to_owned)),
            removable: true,
            query,
        });
    }
    Some(drives)
}

impl RemovableQuery {
    pub fn mounted(&self) -> bool {
        self.expected.is_some()
    }
    pub fn device(&self) -> String {
        format!("/dev/{}", self.pin.name())
    }

    /// All rechecks run off the GTK thread. The kernel's view must
    /// agree with both the selected row and the storage service.
    pub(super) async fn verify(
        &self,
        expected: Option<Option<Mount>>,
    ) -> Result<Option<Mount>, StorageIssue> {
        let pin = self.pin.clone();
        tokio::task::spawn_blocking(move || {
            if !pin.current() || !pin.removable() {
                return Err(Changed);
            }
            let mounts = mounts::read()?;
            let active = selected(&mounts, pin.name(), pin.number())?.cloned();
            if expected.is_some_and(|wanted| wanted != active) || !pin.current() {
                return Err(Changed);
            }
            Ok(active)
        })
        .await
        .map_err(|_| Unavailable)?
    }

    /// Called only after confirmation describing possible service start
    /// and disk wake. A second review is needed for any actual operation.
    pub async fn inspect(self) -> Result<RemovableReview, StorageIssue> {
        let evidence = tokio::time::timeout(Duration::from_secs(6), udisks::inspect(&self))
            .await
            .map_err(|_| Unavailable)??;
        Ok(RemovableReview {
            query: self,
            evidence,
        })
    }
}

impl RemovableReview {
    pub fn device(&self) -> String {
        self.query.device()
    }
    pub fn label(&self) -> &str {
        &self.evidence.label
    }
    pub fn filesystem(&self) -> &str {
        &self.evidence.kind
    }
    pub fn mountpoint(&self) -> Option<&str> {
        self.query.expected.as_ref()?.point.to_str()
    }
    pub fn read_only(&self) -> bool {
        self.evidence.read_only
    }

    pub async fn apply(self, action: MediaAction) -> Result<(), StorageIssue> {
        if self.query.mounted() != (action == MediaAction::Unmount)
            || action == MediaAction::MountReadWrite && self.read_only()
        {
            return Err(Protected);
        }
        tokio::time::timeout(
            Duration::from_secs(60),
            udisks::apply(&self.query, &self.evidence, action),
        )
        .await
        .map_err(|_| Unconfirmed)?
    }
}
