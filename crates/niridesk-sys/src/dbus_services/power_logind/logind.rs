//! Pure `zbus` async client for `org.freedesktop.login1.Manager` and `Session`.
//!
//! - **What this module owns**: `InhibitGuard` RAII inhibitor FD wrapper and `LogindManager`
//!   operations (idle/sleep inhibitors, `PrepareForSleep` subscription, suspend/reboot/power-off,
//!   session path resolution, session termination, and `SetLockedHint`).
//! - **Explicitly does NOT own**: `PowerProfilesClient` (`power_profiles.rs`),
//!   `PerfOrchestrator` (`perf_orchestrator.rs`), or PAM authentication (`crate::pam`).
//! - **Safety & degradation invariant**: Dropping `InhibitGuard` closes the underlying Unix FD
//!   to immediately release the inhibitor lock; unavailable logind calls return typed
//!   `DbusServiceError` values. Session resolution prefers `$XDG_SESSION_ID` and falls back to
//!   `GetSessionByPID`.

use std::env;

use tokio::sync::mpsc;
use zbus::{Connection, OwnedFd, OwnedObjectPath, Proxy};

use super::super::{
    DBUS_CALL_TIMEOUT, DBUS_CONNECT_TIMEOUT, DBUS_LONG_TIMEOUT, DbusServiceError,
    is_bidi_or_format_char, next_stream_item, sanitize_display_text, with_dbus_timeout,
};

const MAX_LOGIND_SESSION_ID_BYTES: usize = 128;
const MAX_INHIBIT_WHO_CHARS: usize = 128;
const MAX_INHIBIT_WHY_CHARS: usize = 256;

#[inline]
pub(super) fn is_valid_logind_session_id(sid: &str) -> bool {
    !sid.is_empty()
        && sid.len() <= MAX_LOGIND_SESSION_ID_BYTES
        && !sid
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
}

/// RAII file-descriptor guard holding a `systemd-logind` inhibitor lock (`idle:sleep` or `sleep`).
/// Dropping `InhibitGuard` closes the underlying Unix FD and immediately releases the inhibitor.
#[derive(Debug)]
pub struct InhibitGuard {
    _fd: OwnedFd,
    what: String,
}

impl InhibitGuard {
    /// A retained descriptor alone is not proof of a live inhibitor. A
    /// logind restart closes the pipe's peer. Probe once on explicit status
    /// or action only. Errors and hangup must never be reported as success.
    pub fn is_held(&self) -> bool {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let mut descriptors = [PollFd::new(&self._fd, PollFlags::empty())];
        matches!(poll(&mut descriptors, Some(&Timespec::default())), Ok(0))
    }

    pub fn what(&self) -> &str {
        &self.what
    }
}

#[derive(Clone)]
pub struct LogindManager {
    conn: Connection,
}

impl LogindManager {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        let conn = with_dbus_timeout(DBUS_CONNECT_TIMEOUT, "logind connect_system", async {
            Ok(Connection::system().await?)
        })
        .await?;
        Ok(Self::new(conn))
    }

    async fn manager_proxy(&self) -> Result<Proxy<'_>, DbusServiceError> {
        Ok(Proxy::new(
            &self.conn,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?)
    }

    /// Acquire a `block` inhibitor on `"idle:sleep"` (Stay-Awake / Caffeine mode).
    pub async fn inhibit_idle_sleep(
        &self,
        who: &str,
        why: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        self.inhibit_raw("idle:sleep", who, why, "block").await
    }

    /// Acquire a `delay` inhibitor on `"sleep"` so `niridesk-shell` can lock the screen before suspend.
    pub async fn inhibit_sleep_delay(
        &self,
        who: &str,
        why: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        self.inhibit_raw("sleep", who, why, "delay").await
    }

    pub async fn inhibit_raw(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        let clean_who = sanitize_display_text(who, MAX_INHIBIT_WHO_CHARS);
        let clean_why = sanitize_display_text(why, MAX_INHIBIT_WHY_CHARS);
        if what.is_empty()
            || mode.is_empty()
            || what
                .chars()
                .any(|c| c.is_control() || is_bidi_or_format_char(c))
            || mode
                .chars()
                .any(|c| c.is_control() || is_bidi_or_format_char(c))
        {
            return Err(DbusServiceError::Rejected(
                "invalid logind inhibitor parameters".into(),
            ));
        }
        let fd: OwnedFd = with_dbus_timeout(DBUS_CALL_TIMEOUT, "logind Inhibit", async {
            let proxy = self.manager_proxy().await?;
            Ok(proxy
                .call("Inhibit", &(what, clean_who.as_str(), clean_why.as_str(), mode))
                .await?)
        })
        .await?;
        Ok(InhibitGuard {
            _fd: fd,
            what: what.to_string(),
        })
    }

    /// Subscribe to `org.freedesktop.login1.Manager.PrepareForSleep(bool)` signals
    /// (`true` right before system sleep, `false` upon resume).
    pub async fn subscribe_prepare_for_sleep(
        &self,
    ) -> Result<(mpsc::Receiver<bool>, tokio::task::JoinHandle<()>), DbusServiceError> {
        let mut sig_stream =
            with_dbus_timeout(DBUS_CALL_TIMEOUT, "logind PrepareForSleep", async {
                let proxy = Proxy::new_owned(
                    self.conn.clone(),
                    "org.freedesktop.login1",
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                )
                .await?;
                Ok(proxy.receive_signal("PrepareForSleep").await?)
            })
            .await?;
        let (tx, rx) = mpsc::channel(16);

        let handle = tokio::spawn(async move {
            while let Some(msg) = next_stream_item(&mut sig_stream).await {
                if let Ok(going_to_sleep) = msg.body().deserialize::<bool>()
                    && tx.send(going_to_sleep).await.is_err()
                {
                    break;
                }
            }
        });

        Ok((rx, handle))
    }

    pub async fn suspend(&self) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_LONG_TIMEOUT, "logind Suspend", async {
            let proxy = self.manager_proxy().await?;
            proxy.call::<_, _, ()>("Suspend", &(true,)).await?;
            Ok(())
        })
        .await
    }

    pub async fn reboot(&self) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_LONG_TIMEOUT, "logind Reboot", async {
            let proxy = self.manager_proxy().await?;
            proxy.call::<_, _, ()>("Reboot", &(true,)).await?;
            Ok(())
        })
        .await
    }

    pub async fn power_off(&self) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_LONG_TIMEOUT, "logind PowerOff", async {
            let proxy = self.manager_proxy().await?;
            proxy.call::<_, _, ()>("PowerOff", &(true,)).await?;
            Ok(())
        })
        .await
    }

    /// Resolve current logind session object path (via `$XDG_SESSION_ID` or `GetSessionByPID`).
    pub async fn current_session_path(&self) -> Result<OwnedObjectPath, DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "logind current_session_path", async {
            let proxy = self.manager_proxy().await?;
            if let Ok(sid_raw) = env::var("XDG_SESSION_ID") {
                let sid = sid_raw.trim();
                if is_valid_logind_session_id(sid)
                    && let Ok(path) = proxy
                        .call::<_, _, OwnedObjectPath>("GetSession", &(sid,))
                        .await
                {
                    return Ok(path);
                }
            }
            Ok(proxy
                .call("GetSessionByPID", &(std::process::id(),))
                .await?)
        })
        .await
    }

    pub async fn terminate_current_session(&self) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_LONG_TIMEOUT, "logind terminate_current_session", async {
            let proxy = self.manager_proxy().await?;
            if let Ok(sid_raw) = env::var("XDG_SESSION_ID") {
                let sid = sid_raw.trim();
                if is_valid_logind_session_id(sid) {
                    proxy.call::<_, _, ()>("TerminateSession", &(sid,)).await?;
                    return Ok(());
                }
            }
            let session_path = self.current_session_path().await?;
            let session_proxy = Proxy::new(
                &self.conn,
                "org.freedesktop.login1",
                session_path.as_str(),
                "org.freedesktop.login1.Session",
            )
            .await?;
            session_proxy.call::<_, _, ()>("Terminate", &()).await?;
            Ok(())
        })
        .await
    }

    pub async fn set_locked_hint(&self, locked: bool) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "logind SetLockedHint", async {
            let session_path = self.current_session_path().await?;
            let session_proxy = Proxy::new(
                &self.conn,
                "org.freedesktop.login1",
                session_path.as_str(),
                "org.freedesktop.login1.Session",
            )
            .await?;
            session_proxy
                .call::<_, _, ()>("SetLockedHint", &(locked,))
                .await?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
#[test]
fn inhibitor_lifetime_depends_on_the_other_end_of_the_descriptor() {
    use std::os::{fd::OwnedFd as LocalFd, unix::net::UnixStream};
    let (local, peer) = UnixStream::pair().unwrap();
    let guard = InhibitGuard {
        _fd: LocalFd::from(local).into(),
        what: "idle:sleep".into(),
    };
    assert!(guard.is_held());
    drop(peer);
    assert!(!guard.is_held());
}
