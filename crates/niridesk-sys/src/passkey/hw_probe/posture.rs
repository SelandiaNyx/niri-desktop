//! Passive posture is limited to service-directory checks. Only an explicit
//! inspection may enumerate devices and ask the default fingerprint reader
//! for a count. No probe starts a secrets provider, opens a secret-transfer
//! session, retrieves a key or authenticates a user.

mod bus;
#[cfg(test)]
mod tests;

use super::{check_rw_access, find_tpm2, inspect_fido_in, probe_uhid_access};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};
use tokio::time::timeout;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyringStatus {
    #[default]
    Unknown,
    Stopped,
    Running,
    NoDefaultCollection,
    Locked,
    Unlocked,
}

/// Only the count is retained. Finger names and credentials are never
/// persisted, sent to the UI or inferred from a daemon's presence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FingerprintStatus {
    #[default]
    Unknown,
    Stopped,
    Running,
    NoReader,
    Count(usize),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityDevices {
    pub tpm2_present: bool,
    pub tpm2_accessible: bool,
    pub uhid_present: bool,
    pub uhid_accessible: bool,
    pub detected_keys: Option<usize>,
}

/// Observed capabilities, never an assertion about how a particular vault
/// is encrypted. No vault header or key is required to construct this view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeySecurityStatus {
    pub keyring: KeyringStatus,
    pub fingerprints: FingerprintStatus,
    pub devices: Option<SecurityDevices>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Query {
    Passive,
    Confirmed,
}

/// The login audit must not substitute the user's mutable "default"
/// alias for the login collection. Keep its states separate from the
/// passkey card's default-collection status.
pub(crate) const LOGIN_COLLECTION_PATH: &str = "/org/freedesktop/secrets/collection/login";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginCollection {
    Stopped,
    Missing,
    Present { locked: bool },
}

trait Provider {
    /// None is absence, Err is an unauthenticated peer or connection failure.
    async fn owner(&self) -> Result<Option<String>, ()>;
    async fn start_reader(&self) -> Result<(), ()>;
    async fn enrollment(&self, owner: &str) -> Result<FingerprintStatus, ()>;
    async fn collection(&self, owner: &str) -> Result<KeyringStatus, ()>;
    async fn login(&self, owner: &str) -> Result<LoginCollection, ()>;
}

async fn fingerprints(source: &impl Provider, query: Query) -> Result<FingerprintStatus, ()> {
    let owner = match source.owner().await? {
        Some(_) if query == Query::Passive => return Ok(FingerprintStatus::Running),
        None if query == Query::Passive => return Ok(FingerprintStatus::Stopped),
        None => {
            source.start_reader().await?;
            source.owner().await?.ok_or(())?
        }
        Some(owner) => owner,
    };
    let result = source.enrollment(&owner).await?;
    if source.owner().await?.as_ref() != Some(&owner) {
        return Err(());
    }
    Ok(result)
}

async fn keyring(source: &impl Provider, query: Query) -> Result<KeyringStatus, ()> {
    let Some(owner) = source.owner().await? else {
        return Ok(KeyringStatus::Stopped);
    };
    if query == Query::Passive {
        return Ok(KeyringStatus::Running);
    }
    let status = source.collection(&owner).await?;
    if source.owner().await?.as_ref() != Some(&owner) {
        return Err(());
    }
    Ok(status)
}

async fn login_collection(source: &impl Provider) -> Result<LoginCollection, ()> {
    let Some(owner) = source.owner().await? else {
        return Ok(LoginCollection::Stopped);
    };
    let result = source.login(&owner).await?;
    if source.owner().await?.as_ref() != Some(&owner) {
        return Err(());
    }
    Ok(result)
}

/// Read only the known login collection's lock bit. Both calls address
/// the same running local peer. No secret transfer or activation.
pub(crate) async fn probe_login_collection() -> Result<LoginCollection, ()> {
    timeout(Duration::from_secs(2), bus::login_status())
        .await
        .map_err(|_| ())?
}

fn hardware() -> SecurityDevices {
    let dev = Path::new("/dev");
    let (tpm2_present, tpm2_accessible) = find_tpm2(Path::new("/sys/class/tpm"), |index| {
        check_rw_access(&dev.join(format!("tpmrm{index}")))
            || check_rw_access(&dev.join(format!("tpm{index}")))
    });
    let (uhid_present, uhid_accessible) = probe_uhid_access(&dev.join("uhid"));
    let (keys, complete) = inspect_fido_in(Path::new("/sys/class/hidraw"));
    let detected_keys = complete.then_some(keys.len());
    SecurityDevices {
        tpm2_present,
        tpm2_accessible,
        uhid_present,
        uhid_accessible,
        detected_keys,
    }
}

async fn reader(query: Query) -> FingerprintStatus {
    let limit = if query == Query::Passive {
        Duration::from_millis(900)
    } else {
        Duration::from_secs(8)
    };
    timeout(limit, bus::fingerprint_status(query))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

/// Shared by the account card and the vault. No reader is contacted.
pub async fn probe_fingerprint_service() -> FingerprintStatus {
    reader(Query::Passive).await
}

/// Explicitly requested by the current user after the card explains that
/// the local fingerprint service may start. No arbitrary username input.
pub async fn inspect_fingerprint_enrollment() -> FingerprintStatus {
    reader(Query::Confirmed).await
}

async fn collect(query: Query) -> PasskeySecurityStatus {
    let (fingerprints, keyring, devices) = tokio::join!(
        reader(query),
        timeout(Duration::from_secs(2), bus::keyring_status(query)),
        async {
            if query == Query::Passive {
                return None;
            }
            timeout(
                Duration::from_secs(3),
                tokio::task::spawn_blocking(hardware),
            )
            .await
            .ok()
            .and_then(Result::ok)
        }
    );
    PasskeySecurityStatus {
        fingerprints,
        keyring: keyring.ok().and_then(Result::ok).unwrap_or_default(),
        devices,
    }
}

pub async fn probe_passkey_security_status() -> PasskeySecurityStatus {
    collect(Query::Passive).await
}

pub async fn inspect_passkey_security_status() -> PasskeySecurityStatus {
    collect(Query::Confirmed).await
}
