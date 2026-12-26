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

use super::super::{
    DBUS_CALL_TIMEOUT, DBUS_CONNECT_TIMEOUT, DbusServiceError, is_bidi_or_format_char,
    sanitize_display_text, variant_as_str, with_dbus_timeout,
};

const MAX_PPD_PROFILES: usize = 16;
const MAX_PPD_PROFILE_CHARS: usize = 64;

#[inline]
pub(super) fn is_valid_ppd_profile(profile: &str) -> bool {
    !profile.is_empty()
        && profile.len() <= MAX_PPD_PROFILE_CHARS
        && !profile
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
}

#[derive(Clone)]
pub struct PowerProfilesClient {
    conn: Connection,
}

impl PowerProfilesClient {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        let conn = with_dbus_timeout(DBUS_CONNECT_TIMEOUT, "PPD connect_system", async {
            Ok(Connection::system().await?)
        })
        .await?;
        Ok(Self::new(conn))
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
        if tokio::time::timeout(
            DBUS_CALL_TIMEOUT,
            primary.get_property::<String>("ActiveProfile"),
        )
        .await
        .is_ok_and(|res| res.is_ok())
        {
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
        let raw: String = with_dbus_timeout(DBUS_CALL_TIMEOUT, "PPD ActiveProfile", async {
            let proxy = self.ppd_proxy().await?;
            Ok(proxy.get_property("ActiveProfile").await?)
        })
        .await?;
        Ok(sanitize_display_text(&raw, MAX_PPD_PROFILE_CHARS))
    }

    pub async fn set_active_profile(&self, profile: &str) -> Result<(), DbusServiceError> {
        if !is_valid_ppd_profile(profile) {
            return Err(DbusServiceError::Rejected(
                "invalid power profile name".into(),
            ));
        }
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "PPD set ActiveProfile", async {
            let proxy = self.ppd_proxy().await?;
            proxy.set_property("ActiveProfile", profile).await?;
            Ok(())
        })
        .await
    }

    pub async fn available_profiles(&self) -> Result<Vec<String>, DbusServiceError> {
        let rows: Vec<HashMap<String, OwnedVariant>> =
            with_dbus_timeout(DBUS_CALL_TIMEOUT, "PPD Profiles", async {
                let proxy = self.ppd_proxy().await?;
                Ok(proxy.get_property("Profiles").await?)
            })
            .await?;
        let mut names = Vec::with_capacity(rows.len().min(MAX_PPD_PROFILES));
        for row in rows.into_iter().take(MAX_PPD_PROFILES) {
            if let Some(p) = row.get("Profile").and_then(variant_as_str) {
                let clean = sanitize_display_text(&p, MAX_PPD_PROFILE_CHARS);
                if !clean.is_empty() {
                    names.push(clean);
                }
            }
        }
        Ok(names)
    }
}
