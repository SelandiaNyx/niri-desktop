//! Mock DDC transport. All lock descriptors and adapter names are local
//! fixtures. Swaps occur at deterministic points before or after the write.
use super::*;
use crate::brightness::transaction::{Change, Driver, Request, execute};
use crate::fs_safe::{effective_uid, transaction::Directory};
use BrightnessError::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

pub(super) struct Data {
    pub fixture: Fixture,
    pub reads: AtomicUsize,
    pub writes: Mutex<Vec<(BrightnessKey, u64)>>,
    pub level: Mutex<Level>,
    pub replaced: AtomicBool,
    swap_after_read: AtomicBool,
    swap_after_write: AtomicBool,
    ignore: AtomicBool,
    reject: AtomicBool,
}

#[derive(Clone)]
pub(super) struct Mock(pub Arc<Data>);
impl Mock {
    pub fn new(external: bool) -> Self {
        let fixture = Fixture::new();
        if external {
            fixture.display("card3-DP-32", 211, 1);
        } else {
            fixture.panel("panel", 400, 1000);
        }
        Self(Arc::new(Data {
            fixture,
            reads: AtomicUsize::new(0),
            writes: Mutex::default(),
            level: Mutex::new(Level::checked(400, 1000).unwrap()),
            replaced: AtomicBool::default(),
            swap_after_read: AtomicBool::default(),
            swap_after_write: AtomicBool::default(),
            ignore: AtomicBool::default(),
            reject: AtomicBool::default(),
        }))
    }
    pub fn key(&self) -> BrightnessKey {
        self.catalog().single().unwrap().key
    }
    pub fn writes(&self) -> Vec<u64> {
        self.0
            .writes
            .lock()
            .unwrap()
            .iter()
            .map(|(_, v)| *v)
            .collect()
    }
    async fn run(
        &self,
        key: BrightnessKey,
        expected: Option<Level>,
        change: Change,
    ) -> Result<BrightnessReading> {
        execute(
            Arc::new(self.clone()),
            Request {
                key,
                expected,
                change,
            },
        )
        .await
    }
}

impl Driver for Mock {
    fn catalog(&self) -> BrightnessInventory {
        let mut v = self.0.fixture.scan();
        if self.0.replaced.load(Ordering::SeqCst) {
            for item in &mut v.devices {
                item.key[0] ^= 1
            }
        }
        v
    }
    fn lock_dir(&self, _: &BrightnessKey) -> Result<Directory> {
        Ok(Directory::open(&self.0.fixture.root, effective_uid()).unwrap())
    }
    fn read(&self, _: &BrightnessDevice) -> Result<Level> {
        self.0.reads.fetch_add(1, Ordering::SeqCst);
        if self.0.swap_after_read.load(Ordering::SeqCst) {
            self.0.replaced.store(true, Ordering::SeqCst)
        }
        Ok(*self.0.level.lock().unwrap())
    }
    fn write(
        &self,
        d: &BrightnessDevice,
        _: Level,
        value: u64,
        _: &std::sync::atomic::AtomicBool,
    ) -> Result<()> {
        if self.0.reject.load(Ordering::SeqCst) {
            return Err(Permission);
        }
        self.0.writes.lock().unwrap().push((d.key, value));
        if self.0.swap_after_write.load(Ordering::SeqCst) {
            self.0.replaced.store(true, Ordering::SeqCst)
        }
        if !self.0.ignore.load(Ordering::SeqCst) {
            self.0.level.lock().unwrap().raw = value
        }
        Ok(())
    }
    fn settle(&self, _: bool) {}
}

#[tokio::test]
async fn same_bus_after_replug_before_or_after_write() {
    let mock = Mock::new(true);
    let key = mock.key();
    mock.0.swap_after_read.store(true, Ordering::SeqCst);
    assert_eq!(mock.run(key, None, Change::Set(80)).await, Err(Changed));
    assert!(mock.writes().is_empty());
    let mock = Mock::new(true);
    let key = mock.key();
    mock.0.swap_after_write.store(true, Ordering::SeqCst);
    assert_eq!(mock.run(key, None, Change::Set(80)).await, Err(Unconfirmed));
    assert_eq!(mock.0.reads.load(Ordering::SeqCst), 1);
    assert_eq!(mock.writes(), vec![800]);
}

#[tokio::test]
async fn missing_readback_denied_or_coarse_levels_are_never_claimed() {
    let m = Mock::new(true);
    let key = m.key();
    m.0.reject.store(true, Ordering::SeqCst);
    assert_eq!(m.run(key, None, Change::Set(76)).await, Err(Permission));
    assert!(m.writes().is_empty());
    m.0.reject.store(false, Ordering::SeqCst);
    m.0.ignore.store(true, Ordering::SeqCst);
    assert_eq!(m.run(key, None, Change::Step(-1)).await, Err(Unconfirmed));
    assert_eq!(m.writes(), vec![390]);
}

#[tokio::test]
async fn read_before_write_and_exact_undo_reject_external_edits() {
    let m = Mock::new(true);
    let key = m.key();
    let original = Level::checked(101, 255).unwrap();
    *m.0.level.lock().unwrap() = original;
    let old = m.run(key, None, Change::Read).await.unwrap();
    assert_eq!(old.percent(), 40);
    let next = m.run(key, Some(old.level), Change::Set(80)).await.unwrap();
    assert!(next.can_restore(&old));
    assert_eq!(next.raw(), (204, 255));
    assert_eq!(
        m.run(key, Some(next.level), Change::Restore(original))
            .await
            .unwrap(),
        old
    );
    assert_eq!(m.writes(), vec![204, 101]);
    for (raw, max) in [(102, 255), (101, 256)] {
        *m.0.level.lock().unwrap() = Level::checked(raw, max).unwrap();
        assert_eq!(
            m.run(key, Some(old.level), Change::Set(80)).await,
            Err(Changed)
        );
    }
    assert_eq!(m.writes(), vec![204, 101]);
}

#[tokio::test]
async fn another_client_must_not_overwrite_an_active_transaction() {
    let m = Mock::new(false);
    let key = m.key();
    let dir = m.lock_dir(&key).unwrap();
    let _guard = dir.lock().unwrap();
    assert_eq!(m.run(key, None, Change::Set(79)).await, Err(Busy));
    assert!(m.writes().is_empty());
    assert_eq!(m.0.reads.load(Ordering::SeqCst), 0);
}
