//! Application-scoped executor and write locks. Windows may be replaced while a
//! package operation holds GApplication open. Such replacements share these
//! resources, but never the previous window's state, GTK objects or callbacks.

use std::io;
use std::sync::Arc;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Mutex;

pub struct StudioWorkers {
    pub tokio_rt: Arc<Runtime>,
    pub theme_write_lock: Arc<Mutex<()>>,
    pub perf_write_lock: Arc<Mutex<()>>,
    pub(crate) package_write_lock: Arc<Mutex<()>>,
    pub notif_write_lock: Arc<Mutex<()>>,
    // Local recording survives a view or window rebuild. The daemon owns
    // every remote recording independently of Studio's process lifetime.
    pub screen_recorder: Arc<Mutex<niridesk_sys::ScreenRecorderController>>,
    pub(crate) recording_shutdown: tokio::sync::watch::Sender<bool>,
}

impl StudioWorkers {
    pub(crate) fn start() -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            tokio_rt: build_studio_tokio_runtime()?,
            theme_write_lock: Arc::default(),
            perf_write_lock: Arc::default(),
            package_write_lock: Arc::default(),
            notif_write_lock: Arc::default(),
            screen_recorder: Arc::default(),
            recording_shutdown: tokio::sync::watch::channel(false).0,
        }))
    }

    /// Called after the last application loop has returned. All process and
    /// file I/O stays on the existing Tokio worker, including a pending stop.
    /// Do not retain the runtime or any GTK objects in the finishing task.
    pub(crate) fn finish_recording(&self) -> bool {
        self.recording_shutdown.send_replace(true);
        let local = self.screen_recorder.clone();
        let task = self.tokio_rt.spawn(async move {
            let mut controller = local.lock().await;
            controller.stop().await.is_ok()
        });
        self.tokio_rt.block_on(async move {
            matches!(
                tokio::time::timeout(std::time::Duration::from_secs(26), task).await,
                Ok(Ok(true))
            )
        })
    }
}

fn start_workers(count: usize) -> io::Result<Runtime> {
    Builder::new_multi_thread()
        .worker_threads(count)
        .enable_all()
        .thread_name("niridesk-studio-io")
        .build()
}

fn with_fallback(mut make: impl FnMut(usize) -> io::Result<Runtime>) -> io::Result<Arc<Runtime>> {
    // GTK owns the main thread. A Tokio current_thread runtime would silently
    // stop driving spawned tasks as soon as the preparation worker returns.
    // Keep an independent driver even in the single-worker fallback.
    make(3).or_else(|_| make(1)).map(Arc::new)
}

pub(super) fn build_studio_tokio_runtime() -> io::Result<Arc<Runtime>> {
    with_fallback(start_workers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn fallback_drives_io_without_a_caller_running_block_on() {
        let mut attempts = Vec::new();
        let rt = with_fallback(|count| {
            attempts.push(count);
            if count > 1 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            start_workers(count)
        })
        .unwrap();
        assert_eq!(attempts, [3, 1]);
        let (tx, rx) = std::sync::mpsc::channel();
        rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(1)).await;
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn driver_failure_is_reported_to_the_application() {
        let mut attempts = 0;
        let result = with_fallback(|_| {
            attempts += 1;
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
        assert_eq!(attempts, 2);
    }
}
