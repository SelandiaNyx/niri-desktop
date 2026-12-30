//! Scope the process-wide recording stop handlers to a single active capture.
//! Command-line interrupts request a clean video boundary. No locks, file
//! operations or process management are performed in the signal handler.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) static STOP: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_signal: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

pub(super) struct Handlers {
    interrupt: libc::sigaction,
    terminate: libc::sigaction,
}

impl Handlers {
    pub(super) fn install() -> io::Result<Self> {
        if INSTALLED.swap(true, Ordering::AcqRel) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "recording already in progress",
            ));
        }
        STOP.store(false, Ordering::Relaxed);
        // SAFETY: libc's plain C sigaction can be zero-initialized. Both old
        // actions point to valid storage. Our callback matches the C ABI and
        // performs just one lock-free atomic store on supported x86_64 hosts.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = stop as *const () as usize;
            libc::sigemptyset(&mut action.sa_mask);
            let mut interrupt = std::mem::zeroed();
            let mut terminate = std::mem::zeroed();
            if libc::sigaction(libc::SIGINT, &action, &mut interrupt) < 0 {
                INSTALLED.store(false, Ordering::Release);
                return Err(io::Error::last_os_error());
            }
            if libc::sigaction(libc::SIGTERM, &action, &mut terminate) < 0 {
                let error = io::Error::last_os_error();
                let _ = libc::sigaction(libc::SIGINT, &interrupt, std::ptr::null_mut());
                INSTALLED.store(false, Ordering::Release);
                return Err(error);
            }
            Ok(Self {
                interrupt,
                terminate,
            })
        }
    }
}

impl Drop for Handlers {
    fn drop(&mut self) {
        // SAFETY: these actions came from successful sigaction calls in
        // install. No other recording can change them before this release.
        unsafe {
            let _ = libc::sigaction(libc::SIGINT, &self.interrupt, std::ptr::null_mut());
            let _ = libc::sigaction(libc::SIGTERM, &self.terminate, std::ptr::null_mut());
        }
        INSTALLED.store(false, Ordering::Release);
    }
}
