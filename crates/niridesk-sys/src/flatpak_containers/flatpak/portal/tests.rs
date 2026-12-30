//! Synthetic v2 provider accepting a single fictitious application ID on an
//! explicit, throwaway Unix session. No activation directories, installed
//! Flatpaks, permission files or host bus endpoints participate.

use super::{
    identity::{
        Deployments,
        tests::{ID, sample},
    },
    service::{PATH, Provider, STORE},
    transaction::{inspect_with, occupy_writer},
    *,
};
use crate::apps_and_store::DesktopAppEntry;
use std::sync::{Arc, Mutex};
use zbus::{
    Connection, fdo,
    message::{Flags, Header},
};

struct Inventory(Identity);

impl Deployments for Inventory {
    async fn verify(&self, _: &DesktopAppEntry) -> Result<Identity, Issue> {
        Ok(self.0.clone())
    }
}

impl Inventory {
    async fn report(&self) -> Result<Report, Issue> {
        inspect_with(&self.0.launcher, self, Provider::Fixture).await
    }
    async fn change(&self) -> Review {
        self.report().await.unwrap().review(Device::Camera).unwrap()
    }
    async fn apply(&self, review: Review) -> Result<Applied, Issue> {
        review.submit_with(self, Provider::Fixture).await
    }
}

#[derive(Default)]
struct Data {
    version: u32,
    camera: Vec<String>,
    microphone: Vec<String>,
    denied: bool,
    writes: usize,
    reads: usize,
    refuse: bool,
    silent: bool,
    retire_during_get: bool,
    disappear: bool,
}

#[derive(Clone)]
struct Fixture(Arc<Mutex<Data>>);

fn header(h: &Header<'_>) {
    assert!(h.destination().unwrap().as_str().starts_with(':'));
    assert!(h.primary().flags().contains(Flags::NO_AUTO_START));
    assert!(!h.primary().flags().contains(Flags::ALLOW_INTERACTIVE_AUTH));
    assert_eq!(h.path().unwrap().as_str(), PATH);
}

#[zbus::interface(name = "org.freedesktop.impl.portal.PermissionStore")]
impl Fixture {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        self.0.lock().unwrap().version
    }

    async fn get_permission(
        &self,
        table: &str,
        resource: &str,
        app: &str,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<Vec<String>> {
        header(&h);
        assert_eq!((table, app), ("devices", ID));
        let retire = self.0.lock().unwrap().retire_during_get;
        if retire {
            conn.release_name(STORE).await.unwrap();
        }
        let mut data = self.0.lock().unwrap();
        data.reads += 1;
        match resource {
            "camera" => Ok(data.camera.clone()),
            "microphone" if data.denied => Err(fdo::Error::AccessDenied("redacted detail".into())),
            "microphone" => Ok(data.microphone.clone()),
            _ => panic!("unexpected device"),
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "v2 D-Bus signature plus message metadata"
    )]
    async fn set_permission(
        &self,
        table: &str,
        create: bool,
        resource: &str,
        app: &str,
        permissions: Vec<String>,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        header(&h);
        assert_eq!((table, create, app), ("devices", false, ID));
        assert_eq!(permissions.len(), 1);
        assert!(matches!(permissions[0].as_str(), "yes" | "no"));
        let disappear = {
            let mut data = self.0.lock().unwrap();
            data.writes += 1;
            if data.refuse {
                return Err(fdo::Error::AccessDenied("private".into()));
            }
            if !data.silent {
                match resource {
                    "camera" => data.camera = permissions,
                    "microphone" => data.microphone = permissions,
                    _ => panic!("unexpected key"),
                }
            }
            data.disappear
        };
        if disappear {
            conn.release_name(STORE).await.unwrap();
        }
        Ok(())
    }
}

impl Fixture {
    async fn serve(&self, address: &str) -> Connection {
        let conn = zbus::connection::Builder::address(address)
            .serve_at(PATH, self.clone())
            .build()
            .await
            .unwrap();
        conn.request_name(STORE).await.unwrap();
        conn
    }
}

fn private_address() -> String {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
    assert_eq!(
        std::env::var("NIRIDESK_PRIVATE_PORTAL_TEST").as_deref(),
        Ok("fixture")
    );
    assert_eq!(
        std::env::var("DBUS_SYSTEM_BUS_ADDRESS").as_deref(),
        Ok("unix:path=/dev/null")
    );
    assert!(
        dir.rsplit('/')
            .next()
            .unwrap()
            .starts_with("nd-portal-test.")
    );
    let addr = format!("unix:path={dir}/bus");
    assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), addr);
    addr
}

#[tokio::test]
#[ignore = "requires the private no-activation portal test bus"]
async fn private_portal_session() {
    let bus = private_address();
    let inventory = Inventory(sample());
    assert_eq!(inventory.report().await.err(), Some(Issue::Stopped));
    let data = Arc::new(Mutex::new(Data {
        version: 1,
        camera: vec!["no".into()],
        microphone: vec!["yes".into()],
        ..Data::default()
    }));
    let fixture = Fixture(data.clone());
    let old = fixture.serve(&bus).await;
    // A name alone never establishes the production executable identity.
    assert_eq!(
        inspect_with(&inventory.0.launcher, &inventory, Provider::Desktop)
            .await
            .err(),
        Some(Issue::Session)
    );
    assert_eq!(inventory.report().await.err(), Some(Issue::Protocol));
    assert_eq!(data.lock().unwrap().reads, 0);
    data.lock().unwrap().version = 2;
    let report = inventory.report().await.unwrap();
    assert_eq!(report.preference(Device::Camera), Ok(Preference::Deny));
    assert_eq!(report.preference(Device::Microphone), Ok(Preference::Allow));
    let review = report.review(Device::Camera).unwrap();
    assert_eq!(review.after(), Preference::Allow);
    let applied = inventory.apply(review).await.unwrap();
    let undo = applied.undo.unwrap();
    assert_eq!(
        applied.report.preference(Device::Camera),
        Ok(Preference::Allow)
    );
    assert_eq!(data.lock().unwrap().microphone, ["yes"]);
    assert!(applied.report.can_restore(&undo));
    assert!(!report.can_restore(&undo));
    assert_eq!(
        inventory
            .apply(report.review(Device::Camera).unwrap())
            .await
            .err(),
        Some(Issue::Changed)
    );
    let inverse = applied.report.review_undo(&undo).unwrap();
    assert!(inverse.restoring());
    assert!(inventory.apply(inverse).await.unwrap().undo.is_none());
    assert_eq!(data.lock().unwrap().camera, ["no"]);
    let revoke = inventory
        .report()
        .await
        .unwrap()
        .review(Device::Microphone)
        .unwrap();
    let changed = inventory.apply(revoke).await.unwrap();
    let restore = changed.report.review_undo(&changed.undo.unwrap()).unwrap();
    assert!(restore.restoring());
    assert_eq!(restore.after(), Preference::Allow);
    inventory.apply(restore).await.unwrap();
    assert_eq!(data.lock().unwrap().writes, 4);

    for (values, expected) in [
        (vec![], Preference::Missing),
        (vec!["ask"], Preference::Ask),
        (vec!["yes", "no"], Preference::Other),
        (vec!["token-never-exposed"], Preference::Other),
    ] {
        let reviewed = inventory.change().await;
        data.lock().unwrap().camera = values.into_iter().map(str::to_owned).collect();
        assert_eq!(inventory.apply(reviewed).await.err(), Some(Issue::Changed));
        let next = inventory.report().await.unwrap();
        assert_eq!(next.preference(Device::Camera), Ok(expected));
        assert_eq!(next.review(Device::Camera).err(), Some(Issue::Unsupported));
        data.lock().unwrap().camera = vec!["no".into()];
    }
    data.lock().unwrap().denied = true;
    let partial = inventory.report().await.unwrap();
    assert_eq!(partial.preference(Device::Microphone), Err(Issue::Denied));
    assert!(partial.review(Device::Camera).is_ok());
    let mut expired = inventory.change().await;
    expired.inspected -= Duration::from_secs(61);
    assert_eq!(inventory.apply(expired).await.err(), Some(Issue::Expired));
    let mut other = sample();
    other.installed.origin = "different".into();
    assert_eq!(
        Inventory(other).apply(inventory.change().await).await.err(),
        Some(Issue::Changed)
    );
    let busy = inventory.change().await;
    let writer = occupy_writer();
    assert_eq!(inventory.apply(busy).await.err(), Some(Issue::Busy));
    drop(writer);
    let stale = inventory.change().await;
    assert!(old.release_name(STORE).await.unwrap());
    let replaced = fixture.serve(&bus).await;
    assert_eq!(inventory.apply(stale).await.err(), Some(Issue::Changed));
    let stale = inventory.change().await;
    data.lock().unwrap().retire_during_get = true;
    assert_eq!(inventory.apply(stale).await.err(), Some(Issue::Changed));
    assert_eq!(data.lock().unwrap().writes, 4);
    assert!(replaced.unique_name().is_some());
    data.lock().unwrap().retire_during_get = false;
    let _replacement = fixture.serve(&bus).await;
    data.lock().unwrap().refuse = true;
    assert_eq!(
        inventory.apply(inventory.change().await).await.err(),
        Some(Issue::Denied)
    );
    data.lock().unwrap().refuse = false;
    data.lock().unwrap().silent = true;
    assert_eq!(
        inventory.apply(inventory.change().await).await.err(),
        Some(Issue::Unverified)
    );
    data.lock().unwrap().silent = false;
    data.lock().unwrap().disappear = true;
    assert_eq!(
        inventory.apply(inventory.change().await).await.err(),
        Some(Issue::Unverified)
    );
    assert_eq!(data.lock().unwrap().writes, 7);
    assert_eq!(data.lock().unwrap().camera, ["yes"]);
    assert_eq!(data.lock().unwrap().microphone, ["yes"]);
}
