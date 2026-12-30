//! Private Unix bus only. A user-owned simulator must fail the production
//! root check. Only the isolated test broker can substitute a seat verdict.
//! No fallback to the host session, daemon, adapters or pairing agent.

mod service;
use super::super::tests::{
    mock::{self, *},
    selected,
};
use super::*;
use service::{Event, Fixture};

fn address() -> String {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let socket = std::env::var("NIRIDESK_BLUEZ_FIXTURE_BUS").unwrap();
    assert!(runtime.starts_with('/'));
    assert_eq!(socket, format!("unix:path={runtime}/bluez-fixture/bus"));
    assert!(!socket.contains([';', ',']));
    for key in ["DBUS_SYSTEM_BUS_ADDRESS", "DBUS_SESSION_BUS_ADDRESS"] {
        assert_ne!(std::env::var(key).ok().as_ref(), Some(&socket));
    }
    socket
}

async fn broker(conn: &Connection) -> Broker<'_> {
    assert!(matches!(Broker::open(conn).await, Err(Issue::Permission)));
    let (mut broker, uid) = Broker::resolve(conn).await.unwrap();
    assert_ne!(uid, 0);
    broker.fixture = Some(Ok(()));
    broker
}

async fn prepare(b: &Broker<'_>, action: Action) -> Change {
    let catalog = b.catalog().await.unwrap();
    let a = selected(&catalog);
    let peer = (!matches!(action, Action::Power(_) | Action::Scan)).then(|| &a.devices()[0]);
    let request = a.request(peer, action).unwrap();
    request.prepare(b).await.unwrap()
}

async fn inverse(receipt: Receipt, b: &Broker<'_>, action: Action) -> Receipt {
    let request = receipt.undo().unwrap().clone();
    assert_eq!(request.action(), action);
    assert_eq!(request.adapter().object_path, A);
    let undo = request.prepare(b).await.unwrap();
    undo.execute(b).await.unwrap()
}

async fn controls(f: &Fixture, b: &Broker<'_>) {
    let power = prepare(b, Action::Power(false)).await;
    assert!(f.state().events.is_empty());
    assert_eq!(power.request().adapter().object_path, A);
    let receipt = power.execute(b).await.unwrap();
    f.state().reconnect = true;
    let enabled = inverse(receipt, b, Action::Power(true)).await;
    assert!(enabled.undo().is_none());
    assert_eq!(f.state().events, [Event::Power(false), Event::Power(true)]);
    f.reset();
    let connected = prepare(b, Action::Connect).await.execute(b).await.unwrap();
    let disconnected = inverse(connected, b, Action::Disconnect).await;
    assert_eq!(disconnected.undo().unwrap().action(), Action::Connect);
    let trusted = prepare(b, Action::Trust(true))
        .await
        .execute(b)
        .await
        .unwrap();
    let revoked = inverse(trusted, b, Action::Trust(false)).await;
    assert_eq!(revoked.undo().unwrap().action(), Action::Trust(true));
    let removed = prepare(b, Action::Forget).await.execute(b).await.unwrap();
    assert!(removed.undo().is_none());
    let data = b.catalog().await.unwrap();
    assert!(selected(&data).devices().is_empty());
    assert_eq!(data.snapshot().devices[0].object_path, OTHER);
    assert_eq!(
        f.state().events,
        [
            Event::Connect,
            Event::Disconnect,
            Event::Trust(true),
            Event::Trust(false),
            Event::Forget(PEER.into())
        ]
    );
    f.reset();
    change(&mut f.state().data, PEER, "UUIDs", uuids(&["1812", "110b"]));
    let receipt = prepare(b, Action::Connect).await.execute(b).await.unwrap();
    assert!(receipt.undo().is_none());
    assert_eq!(f.state().events, [Event::Connect]);
}

async fn races(f: &Fixture, b: &mut Broker<'_>) {
    f.reset();
    let action = prepare(b, Action::Trust(true)).await;
    b.fixture = Some(Err(Issue::Session));
    assert!(matches!(action.execute(b).await, Err(Issue::Session)));
    b.fixture = Some(Ok(()));
    let action = prepare(b, Action::Forget).await;
    change(&mut f.state().data, PEER, "Connected", true.into());
    assert!(matches!(
        action.execute(b).await,
        Err(Issue::Changed | Issue::Occupied)
    ));
    change(&mut f.state().data, PEER, "Connected", false.into());
    let power = prepare(b, Action::Power(false)).await;
    change(&mut f.state().data, PEER, "Connected", true.into());
    assert!(matches!(power.execute(b).await, Err(Issue::Changed)));
    assert!(f.state().events.is_empty());
    f.reset();
    let connect = prepare(b, Action::Connect).await;
    let peer = f.state().data.remove(&path(PEER)).unwrap();
    f.state().data.insert(path(SECOND), peer);
    assert!(matches!(connect.execute(b).await, Err(Issue::Changed)));
    assert!(f.state().events.is_empty());
    for action in [Action::Trust(true), Action::Connect, Action::Forget] {
        f.reset();
        f.state().cross = true;
        let result = prepare(b, action).await.execute(b).await;
        assert!(matches!(result, Err(Issue::Unverified)));
        assert_eq!(f.state().events.len(), 1);
    }
    f.reset();
    f.state().deny = true;
    assert!(matches!(
        prepare(b, Action::Connect).await.execute(b).await,
        Err(Issue::Permission)
    ));
    assert_eq!(f.state().events, [Event::Connect]);
    f.reset();
    f.state().lost = true;
    assert!(matches!(
        prepare(b, Action::Connect).await.execute(b).await,
        Err(Issue::Unverified)
    ));
    assert_eq!(f.state().events, [Event::Connect]);
}

fn nearby(f: &Fixture) {
    f.reset();
    for key in ["Paired", "Bonded"] {
        change(&mut f.state().data, PEER, key, false.into());
    }
}

fn stopped(f: &Fixture) {
    assert!(matches!(&f.state().events[..], [Event::Start(a),Event::Stop(b)] if a==b));
}

async fn search(b: &Broker<'_>) -> (Discovery, Stop) {
    prepare(b, Action::Scan).await.discovery().unwrap()
}

async fn discovery(f: &Fixture, b: &Broker<'_>) {
    let short = Duration::from_millis(420);
    nearby(f);
    let (scan, stop) = search(b).await;
    drop(stop);
    assert!(matches!(scan.run_on(b, short).await, Err(Issue::Cancelled)));
    assert!(f.state().events.is_empty());
    nearby(f);
    let (scan, stop) = search(b).await;
    f.state().stop = Some(stop);
    // Stop is delivered from the method handler, before the worker
    // starts waiting. It still releases the same sender immediately.
    let data = scan.run_on(b, Duration::from_secs(90)).await.unwrap();
    stopped(f);
    let a = selected(&data);
    let peer = &a.devices()[0];
    assert!(peer.discovered());
    let pair = a
        .request(Some(peer), Action::Pair)
        .unwrap()
        .prepare(b)
        .await
        .unwrap();
    let receipt = pair.execute(b).await.unwrap();
    assert!(receipt.undo().is_none());
    assert!(matches!(
        &f.state().events[..],
        [Event::Start(_), Event::Stop(_), Event::Pair]
    ));
    assert!(
        !selected(&b.catalog().await.unwrap()).devices()[0]
            .info()
            .trusted
    );
    nearby(f);
    let (scan, _stop) = search(b).await;
    f.state().delay = true;
    let data = scan.run_on(b, short).await.unwrap();
    stopped(f);
    let a = selected(&data);
    let pair = a
        .request(Some(&a.devices()[0]), Action::Pair)
        .unwrap()
        .prepare(b)
        .await
        .unwrap();
    f.state().cross = true;
    assert!(matches!(pair.execute(b).await, Err(Issue::Unverified)));
    assert_eq!(f.state().events.len(), 3);
    nearby(f);
    change(&mut f.state().data, PEER, "RSSI", (-42_i16).into());
    let (scan, _stop) = search(b).await;
    let data = scan.run_on(b, short).await.unwrap();
    let a = selected(&data);
    assert!(matches!(
        a.request(Some(&a.devices()[0]), Action::Pair),
        Err(Issue::ScanFirst)
    ));
    stopped(f);
    for mode in 0..4 {
        nearby(f);
        let (scan, _stop) = search(b).await;
        let expected = match mode {
            0 => {
                f.state().deny = true;
                Issue::Permission
            }
            1 => {
                f.state().short = true;
                Issue::Incomplete
            }
            2 => {
                f.state().lost = true;
                Issue::Unverified
            }
            _ => {
                f.state().refuse_stop = true;
                Issue::Unverified
            }
        };
        assert_eq!(scan.run_on(b, short).await.err(), Some(expected));
        if mode == 0 {
            assert!(matches!(&f.state().events[..], [Event::Start(_)]));
        } else {
            stopped(f);
        }
    }
    // Another peer starts scanning during our lease. Stop once, leave
    // that session alone and block commands until it finishes.
    nearby(f);
    f.state().preserve = true;
    let (scan, _stop) = search(b).await;
    let data = scan.run_on(b, short).await.unwrap();
    stopped(f);
    assert_eq!(selected(&data).can_scan(), Err(Issue::Discovering));
}

#[tokio::test]
#[ignore = "requires the dedicated synthetic BlueZ Unix bus"]
async fn private_bus_binds_radios_reviews_and_discovery_to_the_right_sender() {
    let socket = address();
    timeout(Duration::from_secs(30), async {
        let f = Fixture::default();
        let conn = zbus::connection::Builder::address(socket.as_str())
            .build()
            .await
            .unwrap();
        assert!(matches!(Broker::open(&conn).await, Err(Issue::Unavailable)));
        let owner = f.serve(&socket).await;
        let mut b = broker(&conn).await;
        controls(&f, &b).await;
        races(&f, &mut b).await;
        discovery(&f, &b).await;
        f.reset();
        let reviewed = prepare(&b, Action::Trust(true)).await;
        owner.release_name(NAME).await.unwrap();
        let successor = f.serve(&socket).await;
        let next = broker(&conn).await;
        assert!(matches!(reviewed.execute(&next).await, Err(Issue::Changed)));
        assert!(matches!(b.catalog().await, Err(Issue::Changed)));
        assert!(f.state().events.is_empty());
        successor.release_name(NAME).await.unwrap();
        eprintln!("BLUEZ_PRIVATE_REVIEW_COMPLETED");
    })
    .await
    .unwrap();
}
