//! The portal store is a per-user service. Accept only the existing socket
//! in a private runtime directory. Never let an address choose a transport,
//! launch a daemon or substitute another user's active session.

use super::Issue;
use rustix::process::{geteuid, getuid};
use std::ffi::OsStr;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};
use tokio::net::UnixStream;
use zbus::Connection;
use zbus::connection::{AuthMechanism, Builder};

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Socket {
    pub(super) uid: u32,
    path: PathBuf,
    file: (u64, u64),
    guid: Option<String>,
}

fn address(path: &Path, supplied: Option<&OsStr>) -> Option<Option<String>> {
    if path
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .any(u8::is_ascii_control)
    {
        return None;
    }
    let Some(value) = supplied else {
        return Some(None);
    };
    let address = value.to_str()?.strip_prefix("unix:path=")?;
    let (encoded, suffix) = address.split_once(',').unwrap_or((address, ""));
    // D-Bus escapes special bytes in option values. Compare each byte only
    // against the trusted runtime socket and always connect by that path.
    let mut bytes = encoded.bytes();
    for expected in path.as_os_str().as_encoded_bytes() {
        let actual = match bytes.next()? {
            b'%' => {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                ((high << 4) | low) as u8
            }
            b';' => return None,
            ch => ch,
        };
        if actual != *expected {
            return None;
        }
    }
    if bytes.next().is_some() || address.ends_with(',') {
        return None;
    }
    if suffix.is_empty() {
        return Some(None);
    }
    let guid = suffix.strip_prefix("guid=")?;
    (guid.len() == 32 && guid.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| Some(guid.to_ascii_lowercase()))
}

fn local() -> Option<Socket> {
    let uid = geteuid();
    if uid.is_root() || uid != getuid() {
        return None;
    }
    let uid = uid.as_raw();
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?);
    if !runtime.is_absolute() || runtime.canonicalize().ok()? != runtime {
        return None;
    }
    let dir = fs::symlink_metadata(&runtime).ok()?;
    if !dir.is_dir() || dir.uid() != uid || dir.mode() & 0o777 != 0o700 {
        return None;
    }
    let path = runtime.join("bus");
    let guid = address(&path, env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref())?;
    let meta = fs::symlink_metadata(&path).ok()?;
    (meta.file_type().is_socket() && meta.uid() == uid).then(|| Socket {
        uid,
        path,
        guid,
        file: (meta.dev(), meta.ino()),
    })
}

pub(super) async fn socket() -> Result<Socket, Issue> {
    tokio::task::spawn_blocking(local)
        .await
        .map_err(|_| Issue::Session)?
        .ok_or(Issue::Session)
}

impl Socket {
    pub(super) async fn connect(&self) -> Result<Connection, Issue> {
        let stream = UnixStream::connect(&self.path)
            .await
            .map_err(|_| Issue::Session)?;
        if stream.peer_cred().map_err(|_| Issue::Session)?.uid() != self.uid
            || socket().await? != *self
        {
            return Err(Issue::Session);
        }
        // Hand the verified stream to zbus. A second pathname lookup could
        // silently reconnect to a replacement broker after credential checks.
        let conn = Builder::unix_stream(stream.into_std().map_err(|_| Issue::Session)?)
            .auth_mechanism(AuthMechanism::External)
            .method_timeout(Duration::from_secs(2))
            .build()
            .await
            .map_err(|_| Issue::Session)?;
        if self
            .guid
            .as_deref()
            .is_some_and(|guid| guid != conn.server_guid().as_str())
        {
            return Err(Issue::Session);
        }
        Ok(conn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_literal_runtime_bus_is_accepted() {
        let path = Path::new("/run/example/bus");
        let good = "unix:path=/run/example/bus";
        assert!(address(path, None).is_some());
        assert!(
            address(
                Path::new("/run/private %&,;/bus"),
                Some("unix:path=/run/private%20%25%26%2c%3b/bus".as_ref())
            )
            .is_some()
        );
        assert!(address(path, Some("unix:path=/run/example/%zz".as_ref())).is_none());
        assert!(address(path, Some("unix:path=/run/example/bus,".as_ref())).is_none());
        assert!(address(path, Some(good.as_ref())).is_some());
        assert!(
            address(
                path,
                Some(format!("{good},guid={}", "a".repeat(32)).as_ref())
            )
            .is_some()
        );
        for bad in [
            "",
            "autolaunch:",
            "unixexec:path=/bin/false",
            "tcp:host=localhost",
            "unix:path=/run/example/other",
            "unix:path=/run/example/bus;autolaunch:",
            "unix:path=/run/example/bus,guid=0",
            "unix:path=/run/example/bus,pid=1",
        ] {
            assert!(address(path, Some(bad.as_ref())).is_none());
        }
    }
}
