//! Deterministic transaction tests. Only a scripted in-memory sequence can
//! answer these requests. No native environment, device or server is used.

use super::super::{transaction::History, *};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

const SERVER: [(u64, u64); 3] = [(4, 5); 3];
const OLD: &str = "off";
const ON: &str = "a2dp-sink";
const CARD: u32 = 7;

fn row(active: &str) -> (AudioCardInfo, CardIdentity) {
    let profiles = [OLD, ON, "headset-head-unit-msbc"]
        .into_iter()
        .map(|name| AudioCardProfileInfo {
            name: name.into(),
            description: "Same local caption".into(),
            sinks: u32::from(name != OLD),
            sources: u32::from(name.starts_with("headset")),
            priority: 7,
            available: true,
            active: active == name,
            bluetooth_codec: BluetoothCodecKind::from_profile_name(name),
        })
        .collect();
    let card = AudioCardInfo {
        index: CARD,
        name: "bluez_card.mock".into(),
        description: "Audio".into(),
        driver: "fixture".into(),
        bus: AudioCardBus::Bluetooth,
        bus_raw: None,
        icon_name: None,
        active_profile: Some(active.into()),
        bluetooth_address: None,
        profiles,
    };
    let id = CardIdentity {
        owner_module: u32::MAX,
        driver: Some("fixture".into()),
        object_serial: Some(12),
        hardware: Default::default(),
        route: [Some("0".into()), None],
    };
    (card, id)
}

fn snapshot(active: &str) -> Catalog {
    Catalog::new(SERVER, vec![row(active)]).expect("synthetic")
}

struct Server {
    reads: RefCell<VecDeque<Catalog>>,
    writes: RefCell<Vec<(u32, String)>>,
    reply: Result<(), ProfileIssue>,
    waited: Cell<u32>,
}

impl Server {
    fn new(frames: impl IntoIterator<Item = Catalog>) -> Self {
        Self {
            reads: RefCell::new(frames.into_iter().collect()),
            writes: RefCell::default(),
            reply: Ok(()),
            waited: Cell::new(0),
        }
    }
}

impl ProfileBackend for Server {
    fn inspect(&self) -> Result<Catalog, ProfileIssue> {
        self.reads
            .borrow_mut()
            .pop_front()
            .ok_or(ProfileIssue::Offline)
    }
    fn write(&self, card: u32, name: &str) -> Result<(), ProfileIssue> {
        self.writes.borrow_mut().push((card, name.to_owned()));
        self.reply
    }
    fn settle(&self) {
        self.waited.set(self.waited.get() + 1);
    }
}

fn proposal(history: &mut History) -> ProfileChange {
    history
        .review(snapshot(OLD))
        .select(CARD, ON)
        .expect("select")
}

#[test]
fn exact_name_and_index_verified_undo_returns_to_off_once() {
    let mut history = History::default();
    let change = proposal(&mut history);
    assert_eq!(change.from_profile().name, OLD);
    assert_eq!(change.to_profile().name, ON);
    let server = Server::new([
        snapshot(OLD),
        snapshot(OLD),
        snapshot(ON),
        snapshot(ON),
        snapshot(OLD),
    ]);
    assert_eq!(
        history.apply(&server, &change, || true),
        Ok(ProfileEffect::Switched)
    );
    assert_eq!(server.waited.get(), 1);
    assert_eq!(
        history.apply(&server, &change, || true),
        Err(ProfileIssue::Changed)
    );
    let undo = history.review(snapshot(ON)).undo(CARD).expect("undo");
    assert!(undo.is_undo());
    assert_eq!(
        history.apply(&server, &undo, || true),
        Ok(ProfileEffect::Restored)
    );
    assert!(history.review(snapshot(OLD)).undo(CARD).is_none());
    assert_eq!(
        *server.writes.borrow(),
        vec![(CARD, ON.into()), (CARD, OLD.into())]
    );
}

#[test]
fn reused_endpoint_card_or_profile_never_writes() {
    for mutation in 0..10 {
        let mut history = History::default();
        let change = proposal(&mut history);
        let mut current = snapshot(OLD);
        let card = &mut current.probe.cards[0];
        match mutation {
            0 => current.server[0].0 += 1,
            1 => current.server[1].0 += 1,
            2 => current.server[2].1 += 1,
            3 => current.keys.get_mut(&CARD).unwrap().object_serial = Some(13),
            4 => card.index += 1,
            5 => card.name.push_str("_new"),
            6 => card.profiles[1].available = false,
            7 => card.profiles[1].sources += 1,
            8 => card.profiles[1].description.push_str("_new"),
            _ => current = snapshot("headset-head-unit-msbc"),
        }
        let server = Server::new([current]);
        assert_eq!(
            history.apply(&server, &change, || true),
            Err(ProfileIssue::Changed)
        );
        assert!(server.writes.borrow().is_empty());
    }
}

#[test]
fn old_confirmation_foreign_session_drop_or_preflight_disconnect_never_writes() {
    let mut history = History::default();
    let expired = proposal(&mut history);
    let other = proposal(&mut History::default());
    let live = proposal(&mut history);
    let server = Server::new([snapshot(OLD)]);
    for token in [expired, other] {
        assert_eq!(
            history.apply(&server, &token, || true),
            Err(ProfileIssue::Changed)
        );
    }
    assert_eq!(
        history.apply(&server, &live, || false),
        Err(ProfileIssue::Changed)
    );
    let live = proposal(&mut history);
    assert_eq!(
        history.apply(&server, &live, || true),
        Err(ProfileIssue::Offline)
    );
    assert!(server.writes.borrow().is_empty());
}

#[test]
fn negative_ack_disconnect_delayed_or_changed_result_never_retries_write() {
    for variant in 0..6 {
        let mut history = History::default();
        let change = proposal(&mut history);
        let mut after = snapshot(ON);
        let mut server = match variant {
            0 => Server::new([snapshot(OLD)]),
            1 => Server::new([snapshot(OLD), snapshot(OLD), snapshot(OLD), snapshot(OLD)]),
            2 => {
                after.server[0].0 += 1;
                Server::new([snapshot(OLD), after])
            }
            3 => Server::new([snapshot(OLD), snapshot("headset-head-unit-msbc")]),
            4 => Server::new([snapshot(OLD), snapshot(OLD)]),
            _ => Server::new([snapshot(OLD), snapshot(ON)]),
        };
        if variant >= 4 {
            server.reply = Err(ProfileIssue::Rejected);
        }
        let expected = if variant == 4 {
            ProfileIssue::Rejected
        } else {
            ProfileIssue::Unverified
        };
        assert_eq!(history.apply(&server, &change, || true), Err(expected));
        assert_eq!(server.writes.borrow().len(), 1);
        assert!(history.review(snapshot(ON)).undo(CARD).is_none());
    }
}

#[test]
fn undo_is_explicitly_lost_when_old_profile_becomes_unavailable() {
    for remove in [false, true] {
        let mut history = History::default();
        let change = proposal(&mut history);
        let mut after = snapshot(ON);
        let profiles = &mut after.probe.cards[0].profiles;
        if remove {
            profiles.remove(0);
        } else {
            profiles[0].available = false;
        }
        let server = Server::new([snapshot(OLD), after]);
        assert_eq!(
            history.apply(&server, &change, || true),
            Ok(ProfileEffect::SwitchedWithoutUndo)
        );
        assert!(history.review(snapshot(ON)).undo(CARD).is_none());
    }
}

#[test]
fn intervening_change_invalidates_undo_before_write_and_never_resurrects_it() {
    let mut history = History::default();
    let change = proposal(&mut history);
    let server = Server::new([
        snapshot(OLD),
        snapshot(ON),
        snapshot("headset-head-unit-msbc"),
    ]);
    history.apply(&server, &change, || true).expect("switch");
    let undo = history.review(snapshot(ON)).undo(CARD).expect("undo");
    assert_eq!(
        history.apply(&server, &undo, || true),
        Err(ProfileIssue::Changed)
    );
    let fresh = history.review(snapshot(ON));
    assert!(fresh.undo_expired());
    assert!(fresh.undo(CARD).is_none());
    assert!(!history.review(snapshot(ON)).undo_expired());
    assert_eq!(server.writes.borrow().len(), 1);
}

#[test]
fn missing_identity_unavailable_target_unknown_active_and_duplicates_fail_closed() {
    let mut history = History::default();
    for case in 0..6 {
        let (mut card, mut key) = row(OLD);
        let mut extra = Vec::new();
        match case {
            0 => key.object_serial = None,
            1 => card.profiles[1].available = false,
            2 => {
                card.active_profile = None;
                card.profiles[0].active = false;
            }
            3 => card.profiles.push(card.profiles[1].clone()),
            4 => extra.push(row(OLD)),
            _ => {
                let (mut second, key) = row(OLD);
                second.index = 18;
                extra.push((second, key));
            }
        }
        extra.push((card, key));
        let now = Catalog::new(SERVER, extra);
        if case >= 3 {
            assert!(matches!(now, Err(ProfileIssue::Incomplete)));
        } else {
            let review = history.review(now.expect("read-only"));
            assert!(review.select(CARD, ON).is_err());
            assert!(review.select(CARD, OLD).is_err());
            assert!(review.select(CARD, "different").is_err());
        }
    }
}

#[test]
fn non_bluetooth_json_never_claims_a_codec_from_a_profile_alone() {
    let cards = parse_pactl_cards_json(r#"[{"name":"alsa_card.usb-device","properties":{"device.bus":"usb"},"profiles":{"a2dp-sink-ldac":{"available":true}}}]"#).unwrap();
    assert_eq!(cards[0].profiles[0].bluetooth_codec, None);
}

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;
use tokio::sync::{Mutex, oneshot};

fn never_open() -> Result<Server, ProfileIssue> {
    panic!("An obsolete or busy request must not open an audio client")
}

#[tokio::test]
async fn card_only_changes_busy_mixer_and_stale_sessions_never_open_a_client() {
    let mixer = Arc::new(Mutex::new(()));
    let session = CardProfiles::new(mixer.clone());
    let other = CardProfiles::new(mixer.clone());
    let read = session
        .read_with(|| Ok(Server::new([snapshot(OLD)])))
        .await
        .unwrap();
    let change = read.select(CARD, ON).unwrap();
    assert_eq!(
        other.apply_with(change.clone(), never_open).await,
        Err(ProfileIssue::Changed)
    );
    let hold = mixer.lock().await;
    assert_eq!(
        session.apply_with(change.clone(), never_open).await,
        Err(ProfileIssue::Busy)
    );
    drop(hold);
    session.revision.fetch_add(1, Ordering::Release);
    assert_eq!(
        session.apply_with(change, never_open).await,
        Err(ProfileIssue::Changed)
    );
    let revision = session.revision.clone();
    let changed = session
        .read_with(move || {
            revision.fetch_add(1, Ordering::Release);
            Ok(Server::new([snapshot(OLD)]))
        })
        .await;
    assert!(matches!(changed, Err(ProfileIssue::Changed)));
}

struct Suspended {
    initiated: RefCell<Option<oneshot::Sender<()>>>,
    proceed: mpsc::Receiver<()>,
    in_write: bool,
    writes: Arc<AtomicUsize>,
}

impl Suspended {
    fn pause(&self) {
        if let Some(signal) = self.initiated.take() {
            signal.send(()).expect("test waiting");
            self.proceed
                .recv_timeout(Duration::from_secs(4))
                .expect("resume test");
        }
    }
}

impl ProfileBackend for Suspended {
    fn inspect(&self) -> Result<Catalog, ProfileIssue> {
        if !self.in_write {
            self.pause();
        }
        let active = if self.writes.load(Ordering::Acquire) == 0 {
            OLD
        } else {
            ON
        };
        Ok(snapshot(active))
    }

    fn write(&self, index: u32, target: &str) -> Result<(), ProfileIssue> {
        assert_eq!((index, target), (CARD, ON));
        self.writes.fetch_add(1, Ordering::Release);
        if self.in_write {
            self.pause();
        }
        Ok(())
    }

    fn settle(&self) {
        panic!("No retry expected");
    }
}

#[tokio::test]
async fn cancelling_before_delivery_prevents_writes_while_in_flight_retains_receipt_and_lock() {
    for in_write in [false, true] {
        let mixer = Arc::new(Mutex::new(()));
        let session = CardProfiles::new(mixer.clone());
        let read = session
            .read_with(|| Ok(Server::new([snapshot(OLD)])))
            .await
            .unwrap();
        let change = read.select(CARD, ON).unwrap();
        let writes = Arc::new(AtomicUsize::new(0));
        let (initiated, parked) = oneshot::channel();
        let (resume, proceed) = mpsc::channel();
        let fake = Suspended {
            initiated: RefCell::new(Some(initiated)),
            proceed,
            in_write,
            writes: writes.clone(),
        };
        let copy = session.clone();
        let operation =
            tokio::spawn(async move { copy.apply_with(change, move || Ok(fake)).await });
        tokio::time::timeout(Duration::from_secs(4), parked)
            .await
            .unwrap()
            .unwrap();
        operation.abort();
        let _ = operation.await;
        assert!(mixer.try_lock().is_err(), "worker still owns mixer");
        resume.send(()).unwrap();
        let lock = tokio::time::timeout(Duration::from_secs(4), mixer.lock())
            .await
            .unwrap();
        drop(lock);
        assert_eq!(writes.load(Ordering::Acquire), usize::from(in_write));
        let current = if in_write { ON } else { OLD };
        let fresh = session
            .read_with(move || Ok(Server::new([snapshot(current)])))
            .await
            .unwrap();
        assert_eq!(fresh.undo(CARD).is_some(), in_write);
    }
}
