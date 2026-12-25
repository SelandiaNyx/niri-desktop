//! Pure `zbus` async client for `power-profiles-daemon` (`org.freedesktop.UPower.PowerProfiles`
//! with automatic fallback to legacy `net.hadess.PowerProfiles`).
//!
//! - **What this module owns**: `PowerProfilesClient` system-bus connection, active profile
//!   getter/setter, and available profile enumeration.
//! - **Explicitly does NOT own**: 4-stage orchestration policy (`perf_orchestrator.rs`) or
//!   `systemd-logind` session/inhibitor calls (`logind.rs`).
//! - **Degradation invariant**: When `power-profiles-daemon` is absent or denies a request,
//!   typed `DbusServiceError` values are returned without panicking or mutating local state.

use std::collections::HashMap;

use zbus::{Connection, OwnedVariant, Proxy};

use super::super::{DbusServiceError, variant_as_str};

#[derive(Clone)]
pub struct PowerProfilesClient {
    conn: Connection,
}

impl PowerProfilesClient {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::system().await?))
    }

    async fn ppd_proxy(&self) -> Result<Proxy<'_>, DbusServiceError> {
        // Primary freedesktop interface (`power-profiles-daemon >= 0.20`), fallback `net.hadess.PowerProfiles`.
        let primary = Proxy::new(
            &self.conn,
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
        )
        .await?;
        if primary.get_property::<String>("ActiveProfile").await.is_ok() {
            return Ok(primary);
        }
        Ok(Proxy::new(
            &self.conn,
            "net.hadess.PowerProfiles",
            "/net/hadess/PowerProfiles",
            "net.hadess.PowerProfiles",
        )
        .await?)
    }

    pub async fn active_profile(&self) -> Result<String, DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        Ok(proxy.get_property("ActiveProfile").await?)
    }

    pub async fn set_active_profile(&self, profile: &str) -> Result<(), DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        proxy.set_property("ActiveProfile", profile).await?;
        Ok(())
    }

    pub async fn available_profiles(&self) -> Result<Vec<String>, DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        let rows: Vec<HashMap<String, OwnedVariant>> = proxy.get_property("Profiles").await?;
        let mut names = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(p) = row.get("Profile").and_then(variant_as_str) {
                names.push(p);
            }
        }
        Ok(names)
    }
}
