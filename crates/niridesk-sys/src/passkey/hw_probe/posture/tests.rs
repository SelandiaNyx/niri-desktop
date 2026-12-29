//! In-memory service directory, reader and collection. Do not connect to
//! actual D-Bus endpoints, PAM, biometric devices or secret stores.

use super::*;
use std::cell::Cell;

#[derive(Default)]
struct Service {
    running: Cell<bool>,
    replaced: bool,
    denied: bool,
    starts: Cell<usize>,
    counts: Cell<usize>,
    properties: Cell<usize>,
}

impl Service {
    fn calls(&self) -> (usize, usize, usize) {
        (self.starts.get(), self.counts.get(), self.properties.get())
    }
}

impl Provider for Service {
    async fn owner(&self) -> Result<Option<String>, ()> {
        if self.denied {
            return Err(());
        }
        if !self.running.get() {
            return Ok(None);
        }
        let changed = self.replaced && (self.counts.get() != 0 || self.properties.get() != 0);
        Ok(Some(if changed { ":1.2" } else { ":1.1" }.into()))
    }
    async fn start_reader(&self) -> Result<(), ()> {
        self.starts.set(self.starts.get() + 1);
        self.running.set(true);
        Ok(())
    }
    async fn enrollment(&self, owner: &str) -> Result<FingerprintStatus, ()> {
        assert_eq!(owner, ":1.1");
        self.counts.set(self.counts.get() + 1);
        Ok(FingerprintStatus::Count(2))
    }
    async fn login(&self, owner: &str) -> Result<LoginCollection, ()> {
        assert_eq!(owner, ":1.1");
        self.properties.set(self.properties.get() + 1);
        Ok(LoginCollection::Present { locked: false })
    }
    async fn collection(&self, owner: &str) -> Result<KeyringStatus, ()> {
        assert_eq!(owner, ":1.1");
        self.properties.set(self.properties.get() + 1);
        Ok(KeyringStatus::Locked)
    }
}

#[tokio::test]
async fn passive_card_creation_and_sync_never_contact_service_processes() {
    let service = Service::default();
    assert_eq!(
        fingerprints(&service, Query::Passive).await,
        Ok(FingerprintStatus::Stopped)
    );
    assert_eq!(
        keyring(&service, Query::Passive).await,
        Ok(KeyringStatus::Stopped)
    );
    service.running.set(true);
    assert_eq!(
        fingerprints(&service, Query::Passive).await,
        Ok(FingerprintStatus::Running)
    );
    assert_eq!(
        keyring(&service, Query::Passive).await,
        Ok(KeyringStatus::Running)
    );
    assert_eq!(service.calls(), (0, 0, 0));
}

#[tokio::test]
async fn confirmed_inspection_never_starts_a_secrets_provider() {
    let service = Service::default();
    assert_eq!(
        keyring(&service, Query::Confirmed).await,
        Ok(KeyringStatus::Stopped)
    );
    assert_eq!(service.calls(), (0, 0, 0));
    assert_eq!(
        fingerprints(&service, Query::Confirmed).await,
        Ok(FingerprintStatus::Count(2))
    );
    assert_eq!(service.calls(), (1, 1, 0));
    assert_eq!(
        keyring(&service, Query::Confirmed).await,
        Ok(KeyringStatus::Locked)
    );
    assert_eq!(service.calls(), (1, 1, 1));
}

#[tokio::test]
async fn denied_or_replaced_peers_never_imply_zero_enrollment_or_unlocked_collection() {
    let denied = Service {
        denied: true,
        ..Default::default()
    };
    assert!(fingerprints(&denied, Query::Confirmed).await.is_err());
    assert!(keyring(&denied, Query::Confirmed).await.is_err());
    assert_eq!(denied.calls(), (0, 0, 0));
    for reader in [true, false] {
        let service = Service {
            running: Cell::new(true),
            replaced: true,
            ..Default::default()
        };
        if reader {
            assert!(fingerprints(&service, Query::Confirmed).await.is_err());
        } else {
            assert!(keyring(&service, Query::Confirmed).await.is_err());
        }
    }
}

#[test]
fn incomplete_hid_inventory_is_distinct_from_an_empty_inventory() {
    use std::{fs, os::unix::fs::symlink};
    let tmp = crate::system_ops::create_unique_stage_dir("passkey-hid").unwrap();
    let root = tmp.0.join("hidraw");
    assert!(!inspect_fido_in(&root).1);
    fs::create_dir(&root).unwrap();
    assert_eq!(inspect_fido_in(&root), (vec![], true));

    let dev = root.join("hidraw17/device");
    fs::create_dir_all(&dev).unwrap();
    assert!(!inspect_fido_in(&root).1);
    let descriptor = dev.join("report_descriptor");
    let real = tmp.0.join("descriptor");
    fs::write(&real, [0x06, 0xD0, 0xF1]).unwrap();
    symlink(&real, &descriptor).unwrap();
    assert!(!inspect_fido_in(&root).1);
    fs::remove_file(&descriptor).unwrap();
    fs::write(&descriptor, [0; 4097]).unwrap();
    assert!(!inspect_fido_in(&root).1);
    fs::rename(&real, &descriptor).unwrap();
    let (devices, complete) = inspect_fido_in(&root);
    assert!(complete);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].hidraw_name, "hidraw17");
}

#[test]
fn tpm_version_and_permissions_belong_to_the_same_device() {
    use std::fs;
    let tmp = crate::system_ops::create_unique_stage_dir("passkey-tpm").unwrap();
    for (label, version) in [("tpm0", "1"), ("tpm5", "2"), ("other", "2")] {
        let dir = tmp.0.join(label);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("tpm_version_major"), version).unwrap();
    }
    assert_eq!(find_tpm2(&tmp.0, |index| index == 0), (true, false));
    assert_eq!(find_tpm2(&tmp.0, |index| index == 5), (true, true));
    assert!(!check_rw_access(&tmp.0.join("tpm5/tpm_version_major")));
}

#[tokio::test]
async fn login_audit_keeps_default_distinct_and_rejects_replaced_owner() {
    let mut service = Service::default();
    assert_eq!(
        login_collection(&service).await,
        Ok(LoginCollection::Stopped)
    );
    assert_eq!(service.calls(), (0, 0, 0));
    service.running.set(true);
    assert_eq!(
        login_collection(&service).await,
        Ok(LoginCollection::Present { locked: false })
    );
    assert_eq!(
        keyring(&service, Query::Confirmed).await,
        Ok(KeyringStatus::Locked)
    );
    let changed = Service {
        replaced: true,
        ..Service::default()
    };
    changed.running.set(true);
    assert!(login_collection(&changed).await.is_err());
    assert_eq!(changed.calls(), (0, 0, 1));
    service.denied = true;
    assert!(login_collection(&service).await.is_err());
    assert_eq!(service.calls(), (0, 0, 2));
}
