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

use super::super::{DbusServiceError, next_stream_item};

/// RAII file-descriptor guard holding a `systemd-logind` inhibitor lock (`idle:sleep` or `sleep`).
/// Dropping `InhibitGuard` closes the underlying Unix FD and immediately releases the inhibitor.
#[derive(Debug)]
pub struct InhibitGuard {
    _fd: OwnedFd,
    what: String,
}

impl InhibitGuard {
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
        Ok(Self::new(Connection::system().await?))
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
        let proxy = self.manager_proxy().await?;
        let fd: OwnedFd = proxy.call("Inhibit", &(what, who, why, mode)).await?;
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
        let proxy = Proxy::new_owned(
            self.conn.clone(),
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?;
        let mut sig_stream = proxy.receive_signal("PrepareForSleep").await?;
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
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("Suspend", &(true,)).await?;
        Ok(())
    }

    pub async fn reboot(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("Reboot", &(true,)).await?;
        Ok(())
    }

    pub async fn power_off(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("PowerOff", &(true,)).await?;
        Ok(())
    }

    /// Resolve current logind session object path (via `$XDG_SESSION_ID` or `GetSessionByPID`).
    pub async fn current_session_path(&self) -> Result<OwnedObjectPath, DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        if let Ok(sid) = env::var("XDG_SESSION_ID")
            && !sid.trim().is_empty()
            && let Ok(path) = proxy
                .call::<_, _, OwnedObjectPath>("GetSession", &(sid.as_str(),))
                .await
        {
            return Ok(path);
        }
        Ok(proxy
            .call("GetSessionByPID", &(std::process::id(),))
            .await?)
    }

    pub async fn terminate_current_session(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        if let Ok(sid) = env::var("XDG_SESSION_ID")
            && !sid.trim().is_empty()
        {
            proxy
                .call::<_, _, ()>("TerminateSession", &(sid.as_str(),))
                .await?;
            return Ok(());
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
    }

    pub async fn set_locked_hint(&self, locked: bool) -> Result<(), DbusServiceError> {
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
    }
}
