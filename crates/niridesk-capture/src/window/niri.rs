//! Resolve one Niri window ID on a persistent IPC connection. Window IDs
//! are process-local. A Wayland stream from another session or a restarted
//! compositor cannot safely use the same decimal ID, even with the same title.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use niridesk_wayland::wayland_client::Connection;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::timeout;

use crate::{CaptureError as Error, WindowArgs};

const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const PICK_TIMEOUT: Duration = Duration::from_secs(75);
const PICK: &str = r#""PickWindow""#;
const MAX_REPLY: usize = 2 * 1024 * 1024;

// Ignore titles, application names and layout. They can be duplicated,
// attacker-controlled and change between picking a target and rendering it.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
struct Window {
    id: u64,
    pid: Option<u32>,
}

#[derive(Deserialize)]
enum Reply {
    PickedWindow(Option<Window>),
    FocusedWindow(Option<Window>),
    Windows(Vec<Window>),
    Version(String),
    Handled,
}

type Stream = BufReader<UnixStream>;

async fn request(stream: &mut Stream, message: &str, deadline: Duration) -> Result<Reply, Error> {
    timeout(deadline, async {
        stream.get_mut().write_all(message.as_bytes()).await?;
        stream.get_mut().write_all(b"\n").await?;
        let mut bytes = Vec::new();
        stream
            .take((MAX_REPLY + 1) as u64)
            .read_until(b'\n', &mut bytes)
            .await?;
        if bytes.len() > MAX_REPLY || bytes.last() != Some(&b'\n') {
            return Err(Error::WindowUnavailable);
        }
        // Never reflect IPC error text or untrusted window metadata into
        // the terminal or a Studio toast. Reject wrong/mixed envelopes.
        serde_json::from_slice::<Result<Reply, String>>(&bytes)
            .ok()
            .and_then(Result::ok)
            .ok_or(Error::WindowUnavailable)
    })
    .await
    .map_err(|_| {
        if message == PICK {
            Error::WindowPickTimeout
        } else {
            Error::WindowUnavailable
        }
    })?
}

fn absolute(path: &Path) -> bool {
    path.is_absolute() && !path.components().any(|c| c == Component::ParentDir)
}

fn display_path() -> Result<PathBuf, Error> {
    // Do not reinterpret inherited socket numbers or let a missing display
    // silently connect to wayland-0 in a different desktop session.
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return Err(Error::WindowUnavailable);
    }
    let display = std::env::var_os("WAYLAND_DISPLAY")
        .map(PathBuf::from)
        .ok_or(Error::NoDisplay)?;
    if absolute(&display) {
        return Ok(display);
    }
    if display.file_name() != Some(display.as_os_str()) {
        return Err(Error::NoDisplay);
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| absolute(p))
        .map(|p| p.join(display))
        .ok_or(Error::NoDisplay)
}

async fn connect(path: &Path) -> Result<UnixStream, Error> {
    let socket = timeout(IPC_TIMEOUT, UnixStream::connect(path))
        .await
        .map_err(|_| Error::WindowUnavailable)??;
    let peer = socket.peer_cred()?;
    if peer.uid() != niridesk_fs::effective_uid() || !peer.pid().is_some_and(|p| p > 0) {
        return Err(Error::WindowUnavailable);
    }
    Ok(socket)
}

pub(super) struct Target {
    stream: Stream,
    window: Window,
}

impl Target {
    pub(super) async fn select(args: &WindowArgs) -> Result<Self, Error> {
        let path = std::env::var_os("NIRI_SOCKET")
            .map(PathBuf::from)
            .filter(|p| absolute(p))
            .ok_or(Error::WindowUnavailable)?;
        let socket = connect(&path).await?;
        Self::resolve(BufReader::new(socket), args.pick, args.exclude_pid).await
    }

    async fn resolve(mut stream: Stream, pick: bool, exclude: Option<u32>) -> Result<Self, Error> {
        let window = if pick {
            match request(&mut stream, PICK, PICK_TIMEOUT).await? {
                Reply::PickedWindow(Some(w)) => w,
                Reply::PickedWindow(None) => return Err(Error::Cancelled),
                _ => return Err(Error::WindowUnavailable),
            }
        } else {
            match request(&mut stream, r#""FocusedWindow""#, IPC_TIMEOUT).await? {
                Reply::FocusedWindow(Some(w)) => w,
                Reply::FocusedWindow(None) => return Err(Error::NoFocusedWindow),
                _ => return Err(Error::WindowUnavailable),
            }
        };
        // Studio can still be underneath its own button. An unverified
        // owner must not turn that click into a capture of the controller.
        if let Some(excluded) = exclude {
            let pid = window
                .pid
                .filter(|pid| *pid > 0)
                .ok_or(Error::WindowUnavailable)?;
            if pid == excluded {
                return Err(Error::Cancelled);
            }
        }
        let mut result = Self { stream, window };
        result.verify().await?;
        Ok(result)
    }

    pub(super) fn id(&self) -> u64 {
        self.window.id
    }

    pub(super) async fn verify(&mut self) -> Result<(), Error> {
        let Reply::Windows(windows) =
            request(&mut self.stream, r#""Windows""#, IPC_TIMEOUT).await?
        else {
            return Err(Error::WindowUnavailable);
        };
        let mut matches = windows.iter().filter(|w| w.id == self.window.id);
        if matches.next() != Some(&self.window) || matches.next().is_some() {
            return Err(Error::WindowUnavailable);
        }
        Ok(())
    }

    pub(super) async fn display(&self) -> Result<Connection, Error> {
        let wayland = connect(&display_path()?).await?;
        let peer = self.stream.get_ref().peer_cred()?;
        let display = wayland.peer_cred()?;
        if peer.pid() != display.pid() || peer.uid() != display.uid() || peer.gid() != display.gid()
        {
            return Err(Error::WindowUnavailable);
        }
        Connection::from_socket(wayland.into_std()?).map_err(|_| Error::NoDisplay)
    }

    // Older Niri may ignore unknown optional fields, notably the output
    // path. Do not send an action unless both --id and --path are known.
    pub(super) async fn direct(&mut self, path: &str, cursor: bool) -> Result<(), Error> {
        let Reply::Version(version) =
            request(&mut self.stream, r#""Version""#, IPC_TIMEOUT).await?
        else {
            return Err(Error::WindowUnavailable);
        };
        if !supports_output_path(&version) {
            return Err(Error::WindowUnavailable);
        }
        self.verify().await?;
        let message = serde_json::json!({
            "Action": { "ScreenshotWindow": {
                "id": self.id(),
                "write_to_disk": true,
                "show_pointer": cursor,
                "send_notification": false,
                "path": path,
            }}
        });
        match request(&mut self.stream, &message.to_string(), IPC_TIMEOUT).await? {
            Reply::Handled => Ok(()),
            _ => Err(Error::WindowUnavailable),
        }
    }
}

fn supports_output_path(version: &str) -> bool {
    let Some((year, rest)) = version.split_once('.') else {
        return false;
    };
    let month = rest.split([' ', '.', '-']).next().unwrap_or_default();
    // Niri switched from 0.x to YY.MM. A development label, unknown
    // scheme or malformed month conveys no guarantee about this action.
    if year.len() != 2
        || month.len() != 2
        || !year
            .bytes()
            .chain(month.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return false;
    }
    matches!((year.parse::<u8>(), month.parse::<u8>()),
        (Ok(y), Ok(m)) if (1..=12).contains(&m) && (y, m) >= (25, 11))
}

#[cfg(test)]
mod tests;
