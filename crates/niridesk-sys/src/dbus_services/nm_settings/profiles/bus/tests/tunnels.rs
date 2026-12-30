//! Synthetic VPN plugin and WireGuard device on the dedicated Unix bus.
//! Enforce their distinct activation arguments, observed states and account
//! permissions. Nothing in this fixture can contact a real network manager.

use super::super::super::policy;
use super::*;
use zbus::Variant;

const CONTROL: &str = "org.freedesktop.NetworkManager.network-control";
const OWN: &str = "org.freedesktop.NetworkManager.settings.modify.own";

#[derive(Clone)]
pub(super) struct Fixture(pub(super) Shared, Arc<Mutex<Live>>);

struct Live {
    rights: HashMap<String, String>,
    vpn_state: u32,
    idle: bool,
    revision: u64,
    temporary: bool,
    replaced: bool,
    switched: bool,
    reads: usize,
}

struct Plugin(Fixture);

#[zbus::interface(name = "org.freedesktop.NetworkManager.VPN.Connection")]
impl Plugin {
    #[zbus(property)]
    fn vpn_state(&self) -> u32 {
        assert!(self.0.plugin());
        self.0.1.lock().unwrap().vpn_state
    }
}

impl Fixture {
    pub(super) fn new(model: Shared) -> Self {
        Self(
            model,
            Arc::new(Mutex::new(Live {
                rights: access().rights,
                vpn_state: 5,
                idle: false,
                revision: 71,
                temporary: false,
                replaced: false,
                switched: false,
                reads: 0,
            })),
        )
    }

    pub(super) fn online(&self) -> bool {
        self.0.lock().unwrap().online
    }

    pub(super) fn plugin(&self) -> bool {
        self.0.lock().unwrap().settings.contains_key("vpn")
    }

    pub(super) fn rights(&self) -> HashMap<String, String> {
        self.1.lock().unwrap().rights.clone()
    }

    pub(super) fn idle(&self) -> bool {
        self.1.lock().unwrap().idle
    }

    pub(super) fn udi(&self, wireguard: bool) -> &'static str {
        let live = self.1.lock().unwrap();
        match (wireguard, live.replaced, live.switched) {
            (true, true, _) => "other-software",
            (true, false, _) => "software",
            (false, _, true) => "other-uplink",
            _ => "uplink",
        }
    }

    pub(super) fn applied(&self) -> (NmSettingsMap, u64) {
        let mut settings = self.0.lock().unwrap().settings.clone();
        let mut live = self.1.lock().unwrap();
        live.reads += 1;
        if live.temporary {
            settings
                .get_mut("ipv4")
                .unwrap()
                .insert("ignore-auto-dns".into(), true.into());
        }
        (settings, live.revision)
    }

    pub(super) async fn serve(&self, socket: &str) -> Connection {
        let plugin = self.plugin();
        let builder = zbus::connection::Builder::address(socket)
            .serve_at(NM_PATH, Root(self.clone()))
            .serve_at(NM_SETTINGS_PATH, Enumeration)
            .serve_at(PROFILE, Saved(self.0.clone()))
            .serve_at(BASE, Activity(false, plugin))
            .serve_at(SESSION, Activity(true, plugin))
            .serve_at(DEVICE, Adapter(false, self.clone()));
        let builder = if plugin {
            builder.serve_at(SESSION, Plugin(self.clone()))
        } else {
            builder.serve_at(LINK, Adapter(true, self.clone()))
        };
        let conn = builder.build().await.unwrap();
        conn.request_name(NM_BUS).await.unwrap();
        conn
    }
}

async fn last_guard(client: &Client<'_>, fixture: &Fixture, item: &Profile) {
    let change = review(client, item, Action::Connect).await.unwrap();
    let settings = fixture.0.lock().unwrap().settings.clone();
    let denied = client
        .0
        .submit(&change, &settings, async { Err(Issue::Remote) })
        .await;
    assert_eq!(denied, Err(Issue::Remote));
    let late = client
        .0
        .submit(&change, &settings, async {
            fixture
                .1
                .lock()
                .unwrap()
                .rights
                .insert(CONTROL.into(), "auth".into());
            Ok(())
        })
        .await;
    assert_eq!(late, Err(Issue::Permission));
    fixture.1.lock().unwrap().rights = access().rights;
    fixture.1.lock().unwrap().switched = true;
    assert_eq!(execute(client, change).await.err(), Some(Issue::Changed));
    fixture.1.lock().unwrap().switched = false;
    assert!(fixture.0.lock().unwrap().runtime.is_empty());
}

async fn automatic(client: &Client<'_>, fixture: &Fixture, item: &Profile) {
    let action = item.automatic_action();
    let change = review(client, item, action).await.unwrap();
    let mut settings = fixture.0.lock().unwrap().settings.clone();
    policy::patch(&mut settings, true).unwrap();
    let denied = client
        .0
        .submit(&change, &settings, async { Err(Issue::Session) })
        .await;
    assert_eq!(denied, Err(Issue::Session));
    let late = client
        .0
        .submit(&change, &settings, async {
            fixture.1.lock().unwrap().rights.clear();
            Ok(())
        })
        .await;
    assert_eq!(late, Err(Issue::Permission));
    fixture.1.lock().unwrap().rights = access().rights;
    settings.remove("custom");
    assert_eq!(
        client.0.submit(&change, &settings, async { Ok(()) }).await,
        Err(Issue::Changed)
    );
    assert!(fixture.0.lock().unwrap().flags.is_empty());
    let receipt = execute(client, change).await.unwrap();
    assert!(receipt.current.summary.is_active);
    assert_eq!(fixture.0.lock().unwrap().flags, [0x41]);
    let undo = review(client, &receipt.current, receipt.inverse)
        .await
        .unwrap();
    let reverted = execute(client, receipt.require_same_link(undo).unwrap())
        .await
        .unwrap();
    assert!(!reverted.current.summary.autoconnect && reverted.current.summary.is_active);
    assert_eq!(fixture.0.lock().unwrap().flags, [0x41, 0x41]);
}

async fn plugin(client: &Client<'_>, fixture: &Fixture, item: &Profile) {
    assert_eq!(
        item.restriction(item.automatic_action()),
        Some(Issue::VpnPolicy)
    );
    let plan = review(client, item, Action::Connect).await.unwrap();
    let receipt = execute(client, plan).await.unwrap();
    let status = client.0.active_summaries().await.unwrap();
    assert_eq!(status.len(), 1);
    assert!(status[0].device.is_none() && status[0].is_active);
    for (state, issue) in [(3, Issue::Transition), (6, Issue::Changed)] {
        fixture.1.lock().unwrap().vpn_state = state;
        assert_eq!(client.0.active_summaries().await.err(), Some(issue));
        assert_eq!(
            review(client, &receipt.current, receipt.inverse)
                .await
                .err(),
            Some(issue)
        );
    }
    fixture.1.lock().unwrap().vpn_state = 5;
    let undo = review(client, &receipt.current, receipt.inverse)
        .await
        .unwrap();
    let result = execute(client, receipt.require_same_link(undo).unwrap())
        .await
        .unwrap();
    assert!(!result.current.summary.is_active);
    assert_eq!(fixture.1.lock().unwrap().reads, 0);
}

async fn wireguard(client: &Client<'_>, fixture: &Fixture, item: &Profile) {
    let plan = review(client, item, Action::Connect).await.unwrap();
    let receipt = execute(client, plan).await.unwrap();
    let current = &receipt.current;
    let action = Action::Disconnect;
    let status = client.0.active_summaries().await.unwrap();
    assert_eq!(status[0].device.as_deref(), Some("private-test"));
    let change = review(client, current, action).await.unwrap();
    let settings = fixture.0.lock().unwrap().settings.clone();
    let raced = client
        .0
        .submit(&change, &settings, async {
            fixture.1.lock().unwrap().revision += 1;
            Ok(())
        })
        .await;
    assert_eq!(raced, Err(Issue::Changed));
    let different = review(client, current, action).await.unwrap();
    assert_eq!(
        receipt.require_same_link(different).err(),
        Some(Issue::Changed)
    );
    assert_eq!(execute(client, change).await.err(), Some(Issue::Changed));
    fixture.1.lock().unwrap().revision = 0;
    assert_eq!(
        review(client, current, action).await.err(),
        Some(Issue::Volatile)
    );
    fixture.1.lock().unwrap().revision = 73;
    fixture.1.lock().unwrap().temporary = true;
    assert_eq!(
        review(client, current, action).await.err(),
        Some(Issue::Volatile)
    );
    fixture.1.lock().unwrap().temporary = false;
    let replaced = review(client, current, action).await.unwrap();
    fixture.1.lock().unwrap().replaced = true;
    assert_eq!(execute(client, replaced).await.err(), Some(Issue::Changed));
    fixture.1.lock().unwrap().replaced = false;
    assert_eq!(fixture.0.lock().unwrap().runtime, [true]);
    automatic(client, fixture, current).await;
    let fresh = client.0.inventory().await.unwrap().profiles()[0].clone();
    let plan = review(client, &fresh, action).await.unwrap();
    let result = execute(client, plan).await.unwrap();
    assert!(!result.current.summary.is_active);
    assert!(fixture.1.lock().unwrap().reads > 0);
}

async fn acl(client: &Client<'_>, fixture: &Fixture) {
    let replace = |user| {
        let entry = Variant::from(vec![format!("user:{user}:")])
            .try_to_owned()
            .unwrap();
        let mut row = fixture.0.lock().unwrap();
        row.settings
            .get_mut("connection")
            .unwrap()
            .insert("permissions".into(), entry);
        row.version += 1;
    };
    replace("other-account");
    let inventory = client.0.inventory().await.unwrap();
    assert!(inventory.profiles().is_empty());
    replace("fixture-user");
    let mine = client.0.inventory().await.unwrap().profiles()[0].clone();
    assert!(!mine.shared());
    assert_eq!(
        mine.restriction(mine.automatic_action()),
        Some(Issue::Permission)
    );
    fixture
        .1
        .lock()
        .unwrap()
        .rights
        .insert(OWN.into(), "yes".into());
    let mine = client.0.inventory().await.unwrap().profiles()[0].clone();
    let change = review(client, &mine, mine.automatic_action())
        .await
        .unwrap();
    let result = execute(client, change).await.unwrap();
    assert!(result.current.summary.autoconnect);
    assert_eq!(fixture.0.lock().unwrap().flags, [0x41, 0x41, 0x61]);
}

#[tokio::test]
#[ignore = "requires the dedicated synthetic NM profiles Unix bus"]
async fn private_bus_separates_plugin_from_wireguard_and_rechecks_access() {
    let socket = private_address();
    tokio::time::timeout(Duration::from_secs(45), async {
        for kind in ["vpn", "wireguard"] {
            let fixture = Fixture::new(Arc::new(Mutex::new(Model {
                settings: map(kind),
                version: 31,
                online: false,
                snapshots: 0,
                flags: Vec::new(),
                runtime: Vec::new(),
            })));
            // Existing idle interface requires a concrete device. The other
            // fixture covers NM creating and removing the software interface.
            fixture.1.lock().unwrap().idle = kind == "wireguard";
            let server = fixture.serve(&socket).await;
            let conn = zbus::connection::Builder::address(socket.as_str())
                .build()
                .await
                .unwrap();
            let client = fixture_client(&conn).await;
            let item = client.0.inventory().await.unwrap().profiles()[0].clone();
            last_guard(&client, &fixture, &item).await;
            if kind == "vpn" {
                plugin(&client, &fixture, &item).await;
            } else {
                wireguard(&client, &fixture, &item).await;
                acl(&client, &fixture).await;
            }
            assert_eq!(fixture.0.lock().unwrap().runtime, [true, false]);
            server.release_name(NM_BUS).await.unwrap();
        }
        eprintln!("TUNNELS_SYNTHETIC_DBUS_COMPLETED");
    })
    .await
    .unwrap();
}
