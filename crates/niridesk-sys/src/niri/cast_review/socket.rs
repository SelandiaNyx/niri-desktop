//! Hold the exact selected compositor socket across review, mutation and
//! verification. Never guess the most recently started compositor. NiriClient
//! additionally checks the UID of every peer before exchanging bytes.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustix::fs::{self, Mode, OFlags, ResolveFlags};

use super::{CastIssue, NiriClient};
use crate::fs_safe::effective_uid;
use crate::niri::is_valid_niri_socket_path;

pub(in crate::niri) struct Socket {
    path: PathBuf,
    pinned: File,
    id: (u64, u64),
}

fn open(path: &Path) -> Option<(File, (u64, u64))> {
    if !is_valid_niri_socket_path(path) {
        return None;
    }
    let pinned = File::from(
        fs::openat2(
            fs::CWD,
            path,
            OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .ok()?,
    );
    let meta = pinned.metadata().ok()?;
    if !meta.file_type().is_socket() || meta.uid() != effective_uid() {
        return None;
    }
    Some((pinned, (meta.dev(), meta.ino())))
}

impl Socket {
    pub(in crate::niri) async fn pin(path: PathBuf) -> Result<Arc<Self>, CastIssue> {
        tokio::task::spawn_blocking(move || {
            let (pinned, id) = open(&path)?;
            // Missing procfs must not break the ordinary event subscription.
            // In that case expose no source for sensitive shortcut actions.
            let meta = std::fs::metadata(format!("/proc/self/fd/{}", pinned.as_raw_fd())).ok()?;
            if (meta.dev(), meta.ino()) != id {
                return None;
            }
            Some(Arc::new(Self { path, pinned, id }))
        })
        .await
        .ok()
        .flatten()
        .ok_or(CastIssue::Unavailable)
    }

    pub(in crate::niri) async fn check(self: &Arc<Self>) -> Result<(), CastIssue> {
        let socket = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            open(&socket.path).is_some_and(|(_, id)| id == socket.id)
        })
        .await
        .unwrap_or(false)
        .then_some(())
        .ok_or(CastIssue::Changed)
    }

    // Keep the socket alive across every await. The descriptor path pins
    // the inode even if an unrelated compositor is started on the old path.
    pub(in crate::niri) fn client(&self) -> NiriClient {
        NiriClient::new(format!("/proc/self/fd/{}", self.pinned.as_raw_fd()))
    }
}
