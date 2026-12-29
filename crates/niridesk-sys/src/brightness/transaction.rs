//! One brightness transaction for Studio, the shell and shortcut requests.
//! A per-device private lock covers re-discovery, reading, one optional
//! write and readback. It serializes our clients, not firmware or other
//! applications. Never retry writes or silently switch displays on failure.

use super::{backlight, ddcci, discovery::Tree, types::*};
use crate::fs_safe::{effective_uid, private_runtime_or_temp_dir, transaction::Directory};
use BrightnessError::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Change {
    Read,
    Set(u8),
    Step(i16),
    Restore(Level),
}

#[derive(Clone)]
pub(super) struct Request {
    pub key: BrightnessKey,
    pub expected: Option<Level>,
    pub change: Change,
}

impl Request {
    pub fn read(key: BrightnessKey) -> Self {
        Self {
            key,
            expected: None,
            change: Change::Read,
        }
    }
}

/// The mock runs the same selection, stale checks and confirmation path.
pub(super) trait Driver: Send + Sync + 'static {
    fn catalog(&self) -> BrightnessInventory;
    fn lock_dir(&self, key: &BrightnessKey) -> Result<Directory>;
    fn read(&self, device: &BrightnessDevice) -> Result<Level>;
    fn write(
        &self,
        device: &BrightnessDevice,
        before: Level,
        raw: u64,
        cancelled: &AtomicBool,
    ) -> Result<()>;
    fn settle(&self, external: bool) {
        if external {
            // Give a DDC monitor a short quiet period before the read.
            std::thread::sleep(Duration::from_millis(55));
        }
    }
}

impl Driver for Tree {
    fn catalog(&self) -> BrightnessInventory {
        BrightnessInventory::scan(self)
    }

    fn lock_dir(&self, key: &BrightnessKey) -> Result<Directory> {
        let root = private_runtime_or_temp_dir("luminance").map_err(|_| Permission)?;
        let parent = Directory::open(&root, effective_uid()).map_err(|_| Permission)?;
        parent.require_private().map_err(|_| Permission)?;
        let name = key
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        parent
            .child(name.as_ref(), true, true)
            .map_err(|_| Permission)
    }

    fn read(&self, device: &BrightnessDevice) -> Result<Level> {
        #[cfg(test)]
        if self.simulated && device.is_external() {
            return Err(Unavailable);
        }
        match device.link {
            Link::Panel { .. } => backlight::read(device),
            Link::External { bus } => ddcci::read(bus),
        }
    }

    fn write(
        &self,
        device: &BrightnessDevice,
        before: Level,
        raw: u64,
        cancelled: &AtomicBool,
    ) -> Result<()> {
        #[cfg(test)]
        if self.simulated && device.is_external() {
            return Err(Unavailable);
        }
        match device.link {
            Link::Panel { .. } => backlight::set(self, device, before, raw, cancelled),
            Link::External { bus } => ddcci::set(bus, raw),
        }
    }
}

fn transact(
    driver: &impl Driver,
    request: Request,
    cancelled: &AtomicBool,
) -> Result<BrightnessReading> {
    let scope = driver.lock_dir(&request.key)?;
    let _guard = scope.lock().map_err(|_| Busy)?;
    let resolve = || driver.catalog().find(request.key).cloned();
    let device = resolve()?;
    let check = || {
        if cancelled.load(Ordering::Acquire) {
            return Err(Unavailable);
        }
        scope.verify().map_err(|_| Changed)?;
        if resolve()? != device {
            return Err(Changed);
        }
        Ok(())
    };
    let current = driver.read(&device)?;
    if request.expected.is_some_and(|previous| current != previous) {
        return Err(Changed);
    }
    let level = match request.change {
        Change::Read => current,
        Change::Set(pct @ 1..=100) => current.for_percent(pct),
        Change::Set(_) => return Err(InvalidLevel),
        Change::Step(delta) => current.step(delta),
        Change::Restore(level) if level.max == current.max && level.raw > 0 => level,
        Change::Restore(_) => return Err(Changed),
    };
    // The display may have been replaced during getvcp. Reject the old
    // result even for read-only callers. An intent cancelled in the blocking
    // queue may complete a read but must not start a write.
    check()?;
    if level != current {
        driver.write(&device, current, level.raw, cancelled)?;
        driver.settle(device.is_external());
        check().map_err(|_| Unconfirmed)?;
        let actual = driver.read(&device).map_err(|_| Unconfirmed)?;
        if level != actual {
            return Err(Unconfirmed);
        }
        check().map_err(|_| Unconfirmed)?;
    }
    Ok(BrightnessReading { device, level })
}

struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release)
    }
}

pub(super) async fn execute(
    driver: Arc<impl Driver>,
    request: Request,
) -> Result<BrightnessReading> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let _cancel = Cancel(cancelled.clone());
    tokio::task::spawn_blocking(move || transact(driver.as_ref(), request, &cancelled))
        .await
        .map_err(|_| Unavailable)?
}

impl BrightnessInventory {
    /// Metadata only. A DDC tool will never run as part of discovery.
    pub async fn discover() -> Result<Self> {
        tokio::task::spawn_blocking(|| Tree::system().catalog())
            .await
            .map_err(|_| Unavailable)
    }
}

impl BrightnessDevice {
    /// Explicit refresh for this endpoint. A different instance on the
    /// same connector must first be selected from a new inventory.
    pub async fn read(&self) -> Result<BrightnessReading> {
        execute(Arc::new(Tree::system()), Request::read(self.key)).await
    }
}

impl BrightnessReading {
    /// Use exactly the level shown while the user moved the slider.
    pub async fn set(&self, percent: u8) -> Result<Self> {
        if !(1..=100).contains(&percent) {
            return Err(InvalidLevel);
        }
        self.change(Change::Set(percent)).await
    }
    pub fn can_restore(&self, previous: &Self) -> bool {
        previous.device == self.device
            && previous.level.max == self.level.max
            && previous.level != self.level
            && previous.level.raw > 0
    }
    /// Restore exact hardware units, including non-round percentages.
    /// Never offer a blind restoration to zero on a lit panel.
    pub async fn restore(&self, previous: &Self) -> Result<Self> {
        if !self.can_restore(previous) {
            return Err(Changed);
        }
        self.change(Change::Restore(previous.level)).await
    }
    async fn change(&self, change: Change) -> Result<Self> {
        execute(
            Arc::new(Tree::system()),
            Request {
                key: self.device.key,
                expected: Some(self.level),
                change,
            },
        )
        .await
    }
}
