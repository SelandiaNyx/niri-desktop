//! Lock-free cached brightness controller (`BrightnessController`) with single-slot coalesced
//! background hardware writes.
//!
//! ## What This Module Owns
//! - Atomic `<1ms` percentage cache (`AtomicU8`), pre-probe delta queue (`AtomicI16`), and
//!   `watch::Sender<u8>` subscriber broadcast.
//! - Background initial hardware probe task and coalesced writer task with drop-based shutdown
//!   signaling (`BrightnessShutdownGuard`).
//!
//! ## What This Module Does NOT Own
//! - Sysfs/DRM discovery or blocking hardware I/O (`backlight.rs`).
//! - VESA DDC/CI `/dev/i2c-*` packet framing or ioctls (`ddcci.rs`).
//! - Shared public types (`types.rs`).
//!
//! ## Degradation & Safety Boundaries
//! - `BrightnessController::unavailable()` returns a zero-task no-op controller suitable for
//!   headless/self-test runs without probing `/dev/i2c-*`.
//! - Steps received before the initial background hardware probe finishes are accumulated in
//!   `pending_delta` rather than clobbering the panel relative to the placeholder `100%`.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicU8, Ordering};
use std::time::Duration;

use tokio::sync::watch;

use super::backlight::{
    detect_brightness_backend, read_hardware_brightness_blocking,
    write_hardware_brightness_blocking,
};
use super::types::{BrightnessBackend, BrightnessError};

struct BrightnessShutdownGuard {
    stopped: Arc<AtomicBool>,
}

impl Drop for BrightnessShutdownGuard {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

/// Non-blocking brightness controller with `<1ms` (`AtomicU8`) state cache and single-slot
/// coalesced background worker so 160Hz GTK4 slider drags never block on sysfs or I2C DDC/CI calls.
#[derive(Clone)]
pub struct BrightnessController {
    backend: Arc<BrightnessBackend>,
    cached_percent: Arc<AtomicU8>,
    initialized: Arc<AtomicBool>,
    pending_delta: Arc<AtomicI16>,
    write_tx: watch::Sender<Option<u8>>,
    percent_tx: watch::Sender<u8>,
    _shutdown_guard: Arc<BrightnessShutdownGuard>,
}

impl BrightnessController {
    /// Return a no-op unavailable controller (safe for read-only / self-test runs without I2C probes).
    pub fn unavailable() -> Self {
        let backend_arc = Arc::new(BrightnessBackend::Unavailable);
        let stopped = Arc::new(AtomicBool::new(true));
        let (write_tx, _write_rx) = watch::channel::<Option<u8>>(None);
        let (percent_tx, _percent_rx) = watch::channel::<u8>(100);
        Self {
            backend: backend_arc,
            cached_percent: Arc::new(AtomicU8::new(100)),
            initialized: Arc::new(AtomicBool::new(true)),
            pending_delta: Arc::new(AtomicI16::new(0)),
            write_tx,
            percent_tx,
            _shutdown_guard: Arc::new(BrightnessShutdownGuard { stopped }),
        }
    }

    /// Create and spawn the background hardware probe + coalesced write worker.
    pub fn spawn_auto() -> Self {
        let backend = detect_brightness_backend();
        let coalesce = match backend {
            BrightnessBackend::DdcCi { .. } => Duration::from_millis(120),
            BrightnessBackend::SysfsBacklight { .. } => Duration::from_millis(50),
            BrightnessBackend::Unavailable => Duration::ZERO,
        };
        Self::spawn_with_backend(backend, coalesce)
    }

    /// Create and spawn background probe/writer tasks for an explicit `backend` and coalesce window.
    pub fn spawn_with_backend(backend: BrightnessBackend, coalesce_window: Duration) -> Self {
        if matches!(backend, BrightnessBackend::Unavailable) {
            return Self::unavailable();
        }
        let backend_arc = Arc::new(backend);
        let cached_percent = Arc::new(AtomicU8::new(100));
        let initialized = Arc::new(AtomicBool::new(false));
        let pending_delta = Arc::new(AtomicI16::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let (write_tx, mut write_rx) = watch::channel::<Option<u8>>(None);
        let (percent_tx, _percent_rx) = watch::channel::<u8>(100);

        // Background initial read (never blocks caller or UI thread!)
        {
            let b = Arc::clone(&backend_arc);
            let cache = Arc::clone(&cached_percent);
            let init_flag = Arc::clone(&initialized);
            let pending = Arc::clone(&pending_delta);
            let stopped_probe = Arc::clone(&stopped);
            let tx = write_tx.clone();
            let pct_tx = percent_tx.clone();
            tokio::spawn(async move {
                if stopped_probe.load(Ordering::Acquire) {
                    return;
                }
                let res =
                    tokio::task::spawn_blocking(move || read_hardware_brightness_blocking(&b))
                        .await;
                if stopped_probe.load(Ordering::Acquire) {
                    return;
                }
                let base_pct = match res {
                    Ok(Ok(actual)) => actual,
                    _ => 100,
                };
                if !init_flag.swap(true, Ordering::AcqRel) {
                    let queued_delta = pending.swap(0, Ordering::AcqRel);
                    let resolved = (i16::from(base_pct) + queued_delta).clamp(0, 100) as u8;
                    cache.store(resolved, Ordering::Release);
                    let _ = pct_tx.send(resolved);
                    if queued_delta != 0 {
                        let _ = tx.send(Some(resolved));
                    }
                }
            });
        }

        // Dedicated coalescing hardware writer task
        {
            let b = Arc::clone(&backend_arc);
            let stopped_writer = Arc::clone(&stopped);
            tokio::spawn(async move {
                while write_rx.changed().await.is_ok() {
                    if stopped_writer.load(Ordering::Acquire) {
                        break;
                    }
                    if !coalesce_window.is_zero() {
                        tokio::time::sleep(coalesce_window).await;
                    }
                    if stopped_writer.load(Ordering::Acquire) {
                        break;
                    }
                    let target = *write_rx.borrow_and_update();
                    let Some(pct) = target else {
                        continue;
                    };
                    let b_clone = Arc::clone(&b);
                    let res = tokio::task::spawn_blocking(move || {
                        write_hardware_brightness_blocking(&b_clone, pct)
                    })
                    .await;
                    if let Ok(Err(err)) = res {
                        tracing::debug!(?err, pct, "hardware brightness write failed");
                    }
                }
            });
        }

        Self {
            backend: backend_arc,
            cached_percent,
            initialized,
            pending_delta,
            write_tx,
            percent_tx,
            _shutdown_guard: Arc::new(BrightnessShutdownGuard { stopped }),
        }
    }

    /// Subscribe to real-time cached brightness percentage updates.
    pub fn subscribe_percent(&self) -> watch::Receiver<u8> {
        self.percent_tx.subscribe()
    }

    pub fn backend(&self) -> &BrightnessBackend {
        &self.backend
    }

    pub fn output_name(&self) -> Option<&str> {
        self.backend.output_name()
    }

    /// Sub-microsecond (`<1ms`) lock-free cached brightness percentage (`0..=100`).
    pub fn get_percent(&self) -> u8 {
        self.cached_percent.load(Ordering::Acquire)
    }

    /// Update the `<1ms` atomic cache immediately and enqueue a coalesced async hardware write.
    pub fn set_percent(&self, percent: u8) -> u8 {
        let clamped = percent.min(100);
        self.pending_delta.store(0, Ordering::Release);
        self.initialized.store(true, Ordering::Release);
        self.cached_percent.store(clamped, Ordering::Release);
        let _ = self.percent_tx.send(clamped);
        let _ = self.write_tx.send(Some(clamped));
        clamped
    }

    /// Step brightness by `delta` percentage points (`-100..=+100`), returning the new percentage in `<1ms`.
    pub fn step(&self, delta: i16) -> u8 {
        if !self.initialized.load(Ordering::Acquire) {
            let next_pending;
            let mut cur = self.pending_delta.load(Ordering::Acquire);
            loop {
                let clamped = cur.saturating_add(delta).clamp(-100, 100);
                match self.pending_delta.compare_exchange_weak(
                    cur,
                    clamped,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        next_pending = clamped;
                        break;
                    }
                    Err(actual) => cur = actual,
                }
            }
            if !self.initialized.load(Ordering::Acquire) {
                let base = i16::from(self.get_percent());
                return (base + next_pending).clamp(0, 100) as u8;
            }
            let remaining = self.pending_delta.swap(0, Ordering::AcqRel);
            if remaining == 0 {
                return self.get_percent();
            }
            let cur = i16::from(self.get_percent());
            let next = (cur + remaining).clamp(0, 100) as u8;
            return self.set_percent(next);
        }
        let mut cur = self.cached_percent.load(Ordering::Acquire);
        let next = loop {
            let target = i16::from(cur).saturating_add(delta).clamp(0, 100) as u8;
            match self.cached_percent.compare_exchange_weak(
                cur,
                target,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break target,
                Err(actual) => cur = actual,
            }
        };
        self.pending_delta.store(0, Ordering::Release);
        let _ = self.percent_tx.send(next);
        let _ = self.write_tx.send(Some(next));
        next
    }

    /// Force an explicit async hardware read and update the atomic cache.
    pub async fn refresh_from_hardware(&self) -> Result<u8, BrightnessError> {
        let b = Arc::clone(&self.backend);
        let pct = tokio::task::spawn_blocking(move || read_hardware_brightness_blocking(&b))
            .await
            .map_err(|e| io::Error::other(e.to_string()))??;
        self.pending_delta.store(0, Ordering::Release);
        self.initialized.store(true, Ordering::Release);
        self.cached_percent.store(pct, Ordering::Release);
        let _ = self.percent_tx.send(pct);
        Ok(pct)
    }
}
