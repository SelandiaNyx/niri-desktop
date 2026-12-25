//! Async Tokio Unix domain socket OpenSSH agent server enforcing `SO_PEERCRED` same-UID access.
//!
//! - **What this file owns**:
//!   - [`SshAgentServer`] lifecycle (`bind`, `socket_path`, `shutdown`, and `Drop` cleanup).
//!   - Per-client bounded frame loop delegating to [`handle_ssh_agent_frame`].
//! - **Explicitly does NOT own**: OpenSSH message semantics (`protocol.rs`), key creation (`keys.rs`),
//!   or `environment.d` drop-in management (`env_dropin.rs`).
//! - **Safety invariants**: Refuses to replace symlinks at `socket_path`, ensures private owned
//!   parent directories via `fs_safe::ensure_owned_private_dir`, sets socket mode `0o600`, enforces
//!   `SO_PEERCRED` (`cred.uid() == effective_uid()`), and rejects zero-length or `> 256 KiB` frames.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, watch};

use crate::fs_safe;

use super::super::PasskeyError;
use super::super::vault::UnlockedVault;
use super::protocol::{SshSignRequestContext, SshUserVerifyOutcome, handle_ssh_agent_frame};
use super::{MAX_SSH_FRAME_BYTES, SSH_AGENT_FAILURE};

/// Async Tokio Unix domain socket OpenSSH agent server enforcing `SO_PEERCRED` same-UID access.
pub struct SshAgentServer {
    socket_path: PathBuf,
    stop_tx: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl SshAgentServer {
    /// Bind `socket_path` (`0o600`, refusing symlinks) and serve requests until dropped or stopped.
    pub fn bind<F>(
        socket_path: PathBuf,
        vault: Arc<Mutex<UnlockedVault>>,
        verify_fn: Arc<Mutex<F>>,
    ) -> Result<Self, PasskeyError>
    where
        F: FnMut(&SshSignRequestContext) -> SshUserVerifyOutcome + Send + 'static,
    {
        if let Ok(meta) = fs::symlink_metadata(&socket_path) {
            if meta.file_type().is_symlink() {
                return Err(PasskeyError::Validation(
                    "refusing to replace symlink at SSH_AUTH_SOCK".into(),
                ));
            }
            let _ = fs::remove_file(&socket_path);
        }
        if let Some(parent) = socket_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs_safe::ensure_owned_private_dir(parent)?;
        }
        let listener = UnixListener::bind(&socket_path)?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;

        let my_uid = fs_safe::effective_uid();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let locked = Arc::new(Mutex::new(false));

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let Ok(cred) = stream.peer_cred() else { continue };
                        if cred.uid() != my_uid {
                            continue;
                        }
                        let peer_pid = cred.pid().and_then(|p| u32::try_from(p).ok());
                        let v_clone = Arc::clone(&vault);
                        let l_clone = Arc::clone(&locked);
                        let f_clone = Arc::clone(&verify_fn);
                        tokio::spawn(async move {
                            let _ = serve_ssh_client(stream, peer_pid, v_clone, l_clone, f_clone).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            socket_path,
            stop_tx,
            task: Some(task),
        })
    }

    /// Return the bound Unix domain socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Signal the accept loop to stop, await task completion, and unlink the socket file.
    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(t) = self.task.take() {
            let _ = t.await;
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

impl Drop for SshAgentServer {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        let _ = fs::remove_file(&self.socket_path);
    }
}

async fn serve_ssh_client<F>(
    mut stream: UnixStream,
    peer_pid: Option<u32>,
    vault: Arc<Mutex<UnlockedVault>>,
    locked: Arc<Mutex<bool>>,
    verify_fn: Arc<Mutex<F>>,
) -> Result<(), PasskeyError>
where
    F: FnMut(&SshSignRequestContext) -> SshUserVerifyOutcome + Send + 'static,
{
    let mut len_buf = [0_u8; 4];
    loop {
        if stream.read_exact(&mut len_buf).await.is_err() {
            break;
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > MAX_SSH_FRAME_BYTES {
            let fail = [SSH_AGENT_FAILURE];
            let _ = stream.write_all(&(fail.len() as u32).to_be_bytes()).await;
            let _ = stream.write_all(&fail).await;
            break;
        }
        let mut req = vec![0_u8; len];
        if stream.read_exact(&mut req).await.is_err() {
            break;
        }
        let resp = {
            let mut v = vault.lock().await;
            let mut l = locked.lock().await;
            let mut f = verify_fn.lock().await;
            handle_ssh_agent_frame(&mut v, &mut l, &req, peer_pid, |ctx| (*f)(ctx))
        };
        if stream
            .write_all(&(resp.len() as u32).to_be_bytes())
            .await
            .is_err()
        {
            break;
        }
        if stream.write_all(&resp).await.is_err() {
            break;
        }
    }
    Ok(())
}
