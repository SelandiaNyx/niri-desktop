//! Synthetic fwupd bus replies. These tests do not contact either D-Bus,
//! enumerate real hardware or invoke an authentication helper.

use super::*;
use std::cell::{Cell, RefCell};
use zbus::Variant;

const A: &str = "0123456789012345678901234567890123456789";
const B: &str = "abcdefabcdefabcdefabcdefabcdefabcdefabcd";

fn row(fields: &[(&str, &str)]) -> Fields {
    fields
        .iter()
        .map(|(key, value)| {
            (
                key.to_string(),
                OwnedVariant::try_from(Variant::from(value.to_string())).unwrap(),
            )
        })
        .collect()
}

#[derive(Default)]
struct Fake {
    running: Cell<bool>,
    installed: bool,
    replaced: bool,
    startup: Cell<usize>,
    devices: Cell<usize>,
    checked: RefCell<Vec<String>>,
    second_failure: bool,
}

impl Provider for Fake {
    async fn owner(&self) -> Reply<Option<String>> {
        if !self.running.get() {
            return Ok(None);
        }
        Ok(Some(
            if self.replaced && self.devices.get() != 0 {
                ":1.2"
            } else {
                ":1.1"
            }
            .into(),
        ))
    }
    async fn activatable(&self) -> Reply<bool> {
        Ok(self.installed)
    }
    async fn start(&self) -> Reply<()> {
        self.startup.set(self.startup.get() + 1);
        self.running.set(true);
        Ok(())
    }
    async fn devices(&self, owner: &str) -> Reply<Vec<Fields>> {
        assert_eq!(owner, ":1.1");
        self.devices.set(self.devices.get() + 1);
        Ok(vec![
            row(&[("Name", "Dock\nNew"), ("DeviceId", A), ("Version", "1")]),
            row(&[("Name", "Adapter"), ("DeviceId", B)]),
        ])
    }
    async fn upgrades(&self, owner: &str, id: &str) -> Reply<Vec<Fields>> {
        assert_eq!(owner, ":1.1");
        self.checked.borrow_mut().push(id.into());
        match id {
            A => Ok(vec![row(&[("Version", "2")]), row(&[("Version", "1.5")])]),
            B if self.second_failure => Err(State::QueryFailed),
            B => Ok(vec![]),
            _ => panic!("invalid id submitted"),
        }
    }
}

#[tokio::test]
async fn passive_never_calls_a_daemon_and_readback_cannot_start_one() {
    let missing = Fake::default();
    assert_eq!(
        inspect(&missing, Query::Inspect).await,
        Err(State::NotActivatable)
    );
    assert_eq!(missing.startup.get(), 0);
    let fake = Fake {
        installed: true,
        ..Fake::default()
    };
    for mode in [Query::Passive, Query::ReadBack] {
        assert_eq!(inspect(&fake, mode).await, Err(State::Stopped));
    }
    fake.running.set(true);
    assert_eq!(inspect(&fake, Query::Passive).await, Err(State::Running));
    assert_eq!((fake.startup.get(), fake.devices.get()), (0, 0));
    assert!(fake.checked.borrow().is_empty());
}

#[tokio::test]
async fn explicit_read_checks_each_device_and_counts_devices_not_releases() {
    let fake = Fake {
        installed: true,
        ..Fake::default()
    };
    let result = inspect(&fake, Query::Inspect).await.unwrap();
    assert_eq!((fake.startup.get(), fake.devices.get()), (1, 1));
    assert_eq!(*fake.checked.borrow(), [A, B]);
    assert_eq!(result.updates_count, Some(1));
    assert_eq!(result.devices[0].name, "Dock New");
    assert_eq!(result.devices[0].update_version.as_deref(), Some("2"));
    assert!(result.devices[1].upgrade_known);
    assert!(result.devices[1].update_version.is_none());
    inspect(&fake, Query::ReadBack).await.unwrap();
    assert_eq!(fake.startup.get(), 1);
}

#[tokio::test]
async fn changed_owner_invalidates_results_and_failed_rows_keep_unknown_counts() {
    let fake = Fake {
        installed: true,
        replaced: true,
        ..Fake::default()
    };
    assert_eq!(inspect(&fake, Query::Inspect).await, Err(State::Changed));
    let denied = Fake {
        installed: true,
        second_failure: true,
        ..Fake::default()
    };
    let partial = inspect(&denied, Query::Inspect).await.unwrap();
    assert_eq!(partial.updates_count, None);
    assert!(partial.devices[0].upgrade_known);
    assert!(!partial.devices[1].upgrade_known);
}

#[tokio::test]
async fn partial_wildcard_duplicate_and_bidi_ids_never_reach_get_upgrades() {
    let fake = Fake::default();
    let malformed = format!("{B}\u{202e}");
    let rows: Vec<_> = [A, A, "123", "*", &malformed]
        .into_iter()
        .map(|id| row(&[("DeviceId", id), ("Name", "Device")]))
        .collect();
    let mut result = inventory(&rows);
    check_upgrades(&fake, ":1.1", &mut result.devices).await;
    assert!(fake.checked.borrow().is_empty());
    assert!(result.devices.iter().all(|d| !d.upgrade_known));
    let many = (0..MAX_DEVICES + 1)
        .map(|_| row(&[("Name", "Device")]))
        .collect::<Vec<_>>();
    let partial = inventory(&many);
    assert_eq!(partial.devices.len(), MAX_DEVICES);
    assert!(partial.truncated && partial.updates_count.is_none());
}
