//! Deterministic server transcript. Check the exact writes, not just the
//! returned visual state. No host sockets, devices or subprocesses.

use super::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
struct Server {
    reading: Rc<Cell<Result<Reading, ClockIssue>>>,
    writes: Rc<RefCell<Vec<Option<u32>>>>,
    effect: Rc<Cell<Effect>>,
}

#[derive(Clone, Copy)]
enum Effect {
    Apply,
    Ignore,
    Fail,
    Disconnect,
    Compete,
}

impl PartialEq for Server {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.reading, &other.reading)
    }
}
impl Eq for Server {}

impl Server {
    fn new(forced: Option<u32>) -> Self {
        let reading = Reading {
            id: 10,
            quantum: 256,
            rate: 44100,
            min: 64,
            max: 512,
            force_rate: None,
            forced,
        };
        Self {
            reading: Rc::new(Cell::new(Ok(reading))),
            writes: Rc::default(),
            effect: Rc::new(Cell::new(Effect::Apply)),
        }
    }
}
impl ClockServer for Server {
    async fn read(&self) -> Result<Reading, ClockIssue> {
        self.reading.get()
    }
    async fn set(&self, new: Option<u32>) -> Result<(), ClockIssue> {
        self.writes.borrow_mut().push(new);
        let old = self.reading.get()?;
        match self.effect.get() {
            Effect::Apply => self.reading.set(Ok(old.with(new))),
            Effect::Ignore => {}
            Effect::Fail => return Err(Unavailable),
            Effect::Disconnect => self.reading.set(Err(Unavailable)),
            Effect::Compete => self.reading.set(Ok(old.with(Some(128)))),
        }
        Ok(())
    }
}

#[tokio::test]
async fn restores_custom_and_unforced_values_once_across_reload() {
    for original in [None, Some(96), Some(256)] {
        let server = Server::new(original);
        let mut ledger = Ledger::default();
        let doc = ledger.load(server.clone()).await.unwrap();
        let choose = || doc.review(Some(Some(512))).unwrap();
        assert!(doc.review(Some(Some(1024))).is_err());
        assert!(doc.review(Some(Some(111))).is_err());
        assert!(doc.review(None).is_err());
        if original != Some(96) {
            assert!(matches!(doc.review(Some(original)), Err(Unchanged)));
        }
        assert!(server.writes.borrow().is_empty());
        let after = ledger.commit(choose()).await.unwrap();
        assert_eq!(after.value.forced, Some(512));
        assert!(matches!(ledger.commit(choose()).await, Err(Changed)));
        let loaded = ledger.load(server.clone()).await.unwrap();
        assert_eq!(loaded.undo, Some(original));
        let undo = || loaded.review(None).unwrap();
        let restored = ledger.commit(undo()).await.unwrap();
        assert_eq!(restored.value.forced, original);
        assert_eq!(restored.undo, None);
        assert!(matches!(ledger.commit(undo()).await, Err(Changed)));
        assert_eq!(&*server.writes.borrow(), &[Some(512), original]);
    }
}

#[tokio::test]
async fn edited_server_or_changed_limits_cannot_receive_a_stale_write() {
    for i in 0..5 {
        let mut ledger = Ledger::default();
        let server = Server::new(Some(256));
        let doc = ledger.load(server.clone()).await.unwrap();
        let review = doc.review(Some(None)).unwrap();
        let mut current = doc.value;
        match i {
            0 => current.forced = Some(128),
            1 => current.force_rate = Some(96000),
            2 => current.id += 1,
            3 => current.rate += 1,
            _ => current.max = 4096,
        }
        server.reading.set(Ok(current));
        assert!(matches!(ledger.commit(review).await, Err(Changed)));
        assert!(server.writes.borrow().is_empty());
    }
}

#[tokio::test]
async fn cannot_undo_a_previous_daemon_or_an_external_change() {
    for replace in [true, false] {
        let mut ledger = Ledger::default();
        let server = Server::new(Some(512));
        let doc = ledger.load(server.clone()).await.unwrap();
        let done = ledger
            .commit(doc.review(Some(None)).unwrap())
            .await
            .unwrap();
        let changed = if replace {
            Server::new(None)
        } else {
            server.reading.set(Ok(done.value.with(Some(128))));
            server.clone()
        };
        let loaded = ledger.load(changed).await.unwrap();
        assert!(loaded.undo.is_none());
        assert!(matches!(
            ledger.commit(done.review(None).unwrap()).await,
            Err(Changed)
        ));
        assert_eq!(&*server.writes.borrow(), &[None]);
    }
}

#[tokio::test]
async fn no_success_retry_or_blind_compensation_without_a_receipt() {
    for effect in [
        Effect::Ignore,
        Effect::Fail,
        Effect::Disconnect,
        Effect::Compete,
    ] {
        let mut ledger = Ledger::default();
        let server = Server::new(None);
        let doc = ledger.load(server.clone()).await.unwrap();
        server.effect.set(effect);
        let request = || doc.review(Some(Some(256))).unwrap();
        assert!(matches!(ledger.commit(request()).await, Err(Unconfirmed)));
        assert!(matches!(ledger.commit(request()).await, Err(Changed)));
        assert_eq!(&*server.writes.borrow(), &[Some(256)]);
        assert!(ledger.receipt.is_none());
    }
}
