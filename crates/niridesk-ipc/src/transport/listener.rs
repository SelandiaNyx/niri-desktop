//! Shell transport adapter. The shared filesystem layer owns private staging,
//! nonblocking stale checks and atomic non-replacing publication. No filesystem
//! work runs on the async reactor or on a GTK caller.

use niridesk_fs::sockets::{BindPolicy, BoundSocket, SocketPublication, bind_owner_socket};
use std::io;
use std::path::Path;
use tokio::net::UnixListener;

use crate::framing::IpcError;

/// Keep an endpoint's identity alongside its async descriptor until the
/// caller explicitly requests managed cleanup. A borrowed pathname alone
/// never confers authority over a socket.
#[derive(Debug)]
pub struct PrivateListener {
    inner: UnixListener,
    publication: Option<SocketPublication>,
}

impl PrivateListener {
    pub(crate) fn from_bound(bound: BoundSocket) -> io::Result<Self> {
        let listener = match UnixListener::from_std(bound.listener) {
            Ok(listener) => listener,
            Err(err) => {
                let _ = bound.publication.remove_if_owned();
                return Err(err);
            }
        };
        Ok(Self {
            inner: listener,
            publication: Some(bound.publication),
        })
    }

    /// Unmanaged listeners (for example, socket activation) retain the
    /// original owner's cleanup policy regardless of the supplied filename.
    pub(crate) fn split(self, requested: Option<&Path>) -> (UnixListener, Option<SocketCleanup>) {
        let cleanup = self
            .publication
            .filter(|p| Some(p.path()) == requested)
            .map(SocketCleanup);
        (self.inner, cleanup)
    }

    pub fn into_inner(self) -> UnixListener {
        self.inner
    }
}

impl From<UnixListener> for PrivateListener {
    fn from(inner: UnixListener) -> Self {
        Self {
            inner,
            publication: None,
        }
    }
}

impl std::ops::Deref for PrivateListener {
    type Target = UnixListener;
    fn deref(&self) -> &UnixListener {
        &self.inner
    }
}

pub(crate) struct SocketCleanup(SocketPublication);

impl Drop for SocketCleanup {
    fn drop(&mut self) {
        if let Err(error) = self.0.remove_if_owned() {
            tracing::warn!(%error, "IPC socket cleanup deferred");
        }
    }
}

/// Bind an owner-only local endpoint, preserving live sockets and foreign files.
pub async fn bind_unix_listener(path: impl AsRef<Path>) -> Result<PrivateListener, IpcError> {
    let path = path.as_ref().to_owned();
    let bound = tokio::task::spawn_blocking(move || {
        bind_owner_socket(&path, BindPolicy::RecoverStale, |_| {})
    })
    .await
    .map_err(io::Error::other)??;
    Ok(PrivateListener::from_bound(bound)?)
}

#[cfg(test)]
mod tests;
