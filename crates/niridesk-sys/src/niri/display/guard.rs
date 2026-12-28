//! Short-lived, same-UID display watchdog. Studio passes one end of a
//! socketpair on fd 0 of a new process group. No filesystem endpoint and
//! no shell. EOF (including a killed parent), malformed votes, and a silent
//! main loop all take the compensation path in the child. A monotonic
//! deadline in the helper is authoritative, independent of the GTK clock.

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream as StdStream;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout, timeout_at};

use crate::fs_safe::{effective_uid, real_uid, resolve_xdg_dir_strict};
use crate::niri::NiriClient;

use super::files::Paths;
use super::model::{Checked, DisplayError as Error, PreviewOutcome, PreviewRequest};
use super::session;

pub const GUARD_ARG: &str = "--internal-display-preview";
pub const CONFIRM_TIME: Duration = Duration::from_secs(10);
const INPUT_LIMIT: usize = 1024 * 1024;
const REPLY_LIMIT: usize = 1024;
const HANDSHAKE: Duration = Duration::from_secs(3);
const KEEP: u8 = 1;
const CANCEL: u8 = 0;

#[derive(Deserialize, Serialize, Debug)]
enum Message {
    Ready,
    Done(Checked<PreviewOutcome>),
}

async fn send<W: AsyncWrite + Unpin, T: Serialize>(
    io: &mut W,
    value: &T,
    limit: usize,
) -> Checked<()> {
    let body = serde_json::to_vec(value).map_err(|_| Error::Invalid)?;
    if body.len() > limit {
        return Err(Error::Invalid);
    }
    io.write_u32(body.len() as u32)
        .await
        .map_err(|_| Error::GuardLost)?;
    io.write_all(&body).await.map_err(|_| Error::GuardLost)
}

async fn read<R: AsyncRead + Unpin, T: DeserializeOwned>(io: &mut R, limit: usize) -> Checked<T> {
    let len = io.read_u32().await.map_err(|_| Error::GuardLost)? as usize;
    if len == 0 || len > limit {
        return Err(Error::GuardLost);
    }
    let mut bytes = vec![0; len];
    io.read_exact(&mut bytes)
        .await
        .map_err(|_| Error::GuardLost)?;
    serde_json::from_slice(&bytes).map_err(|_| Error::GuardLost)
}

async fn vote(socket: &mut UnixStream, duration: Duration) -> bool {
    // No pre-authorized keep is possible. A byte queued before Ready means
    // the channel is invalid (or an early request to cancel).
    if !matches!(socket.try_read(&mut [0;1]),Err(e) if e.kind()==ErrorKind::WouldBlock) {
        return false;
    }
    let deadline = Instant::now() + duration;
    let decision = timeout_at(deadline, async {
        send(socket, &Message::Ready, REPLY_LIMIT).await?;
        socket.read_u8().await.map_err(|_| Error::GuardLost)
    })
    .await;
    matches!(decision, Ok(Ok(KEEP))) && Instant::now() < deadline
}

async fn child_main() -> Checked<()> {
    if effective_uid() != real_uid() {
        return Err(Error::Unavailable);
    }
    let fd = io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|_| Error::GuardLost)?;
    let stream = StdStream::from(fd);
    stream.peer_addr().map_err(|_| Error::GuardLost)?;
    stream.set_nonblocking(true).map_err(|_| Error::GuardLost)?;
    let mut stream = UnixStream::from_std(stream).map_err(|_| Error::GuardLost)?;
    if stream.peer_cred().map_err(|_| Error::GuardLost)?.uid() != effective_uid() {
        return Err(Error::GuardLost);
    }
    let request = timeout(HANDSHAKE, read(&mut stream, INPUT_LIMIT))
        .await
        .map_err(|_| Error::GuardLost)??;
    let result = async {
        let socket = std::env::var_os("NIRI_SOCKET").ok_or(Error::Unavailable)?;
        let client = NiriClient::from_env().map_err(|_| Error::Unavailable)?;
        // Never switch to another session discovered after a socket vanished.
        if client.socket_path() != std::path::Path::new(&socket) {
            return Err(Error::Unavailable);
        }
        session::run(Paths::discover()?, &client, request, || {
            vote(&mut stream, CONFIRM_TIME)
        })
        .await
    }
    .await;
    timeout(
        HANDSHAKE,
        send(&mut stream, &Message::Done(result), REPLY_LIMIT),
    )
    .await
    .map_err(|_| Error::GuardLost)?
}

/// Called by the Studio binary before GTK or single-instance activation.
pub fn run_preview_helper() -> bool {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    let result = runtime.block_on(child_main());
    runtime.shutdown_timeout(Duration::from_secs(1));
    result.is_ok()
}

async fn supervise(
    client: &NiriClient,
    request: PreviewRequest,
    ready: oneshot::Sender<std::time::Instant>,
    choice: oneshot::Receiver<bool>,
) -> Checked<PreviewOutcome> {
    let (left, right) = StdStream::pair().map_err(|_| Error::GuardLost)?;
    left.set_nonblocking(true).map_err(|_| Error::GuardLost)?;
    let channel = UnixStream::from_std(left).map_err(|_| Error::GuardLost)?;
    let (mut reader, mut writer) = channel.into_split();
    let mut cmd = crate::cmd_env::sanitized_tokio_reexec();
    cmd.env("NIRI_SOCKET", client.socket_path());
    for (key, rel) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        cmd.env(
            key,
            resolve_xdg_dir_strict(key, rel).map_err(|_| Error::Storage)?,
        );
    }
    if let Some(dir) =
        std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| std::path::Path::new(dir).is_absolute())
    {
        cmd.env("XDG_RUNTIME_DIR", dir);
    }
    cmd.arg(GUARD_ARG)
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::from(OwnedFd::from(right)))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|_| Error::GuardLost)?;
    // Command retains its Stdio. Releasing that copy lets reads observe EOF
    // if the child exits during preflight.
    drop(cmd);
    send(&mut writer, &request, INPUT_LIMIT).await?;
    let first: Message = read(&mut reader, REPLY_LIMIT).await?;
    let outcome = match first {
        Message::Done(result) => result,
        Message::Ready => {
            let presented = ready.send(std::time::Instant::now()).is_ok();
            let reply = read::<_, Message>(&mut reader, REPLY_LIMIT);
            tokio::pin!(reply);
            let message = tokio::select! {
                value=&mut reply=>value?,
                keep=async {presented && choice.await.unwrap_or(false)}=>{
                    // The child may already be reverting after its own timer
                    // elapsed. A failed vote write doesn't discard its report.
                    let _=writer.write_u8(if keep{KEEP}else{CANCEL}).await;
                    reply.await?
                }
            };
            let Message::Done(result) = message else {
                return Err(Error::GuardLost);
            };
            result
        }
    };
    if !child.wait().await.is_ok_and(|status| status.success()) {
        return Err(Error::GuardLost);
    }
    outcome
}

/// The GTK caller owns a short application hold. Losing the dialog drops the
/// choice sender, which cancels immediately. Only a broken helper should
/// approach this outer deadline, well beyond validation, preview and recovery.
pub async fn preview_display(
    client: &NiriClient,
    request: PreviewRequest,
    ready: oneshot::Sender<std::time::Instant>,
    choice: oneshot::Receiver<bool>,
) -> Checked<PreviewOutcome> {
    timeout(
        Duration::from_secs(55),
        supervise(client, request, ready, choice),
    )
    .await
    .map_err(|_| Error::GuardLost)?
}

#[cfg(test)]
mod tests;
