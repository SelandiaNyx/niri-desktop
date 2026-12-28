//! The post-fork side of a desktop launch. Use only async-signal-safe
//! syscalls and stack masks until exec. Never release a child with a
//! silently clipped CPU set. The parent receives a one-byte result before
//! exec using an anonymous close-on-exec socket, independent of stdout.

use libc::cpu_set_t;
use std::{io, os::fd::RawFd};

fn read_mask() -> io::Result<cpu_set_t> {
    // SAFETY: All bit patterns are valid for the Linux unsigned bitmap.
    let mut mask: cpu_set_t = unsafe { std::mem::zeroed() };
    // SAFETY: pid 0 is the calling thread and the buffer has exactly the stated size.
    if unsafe { libc::sched_getaffinity(0, size_of::<cpu_set_t>(), &mut mask) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(mask)
}

fn set(mask: &cpu_set_t) -> io::Result<()> {
    // SAFETY: The initialized mask lives through the syscall. No peer PID
    // can be affected by a numeric PID race because 0 means this thread.
    if unsafe { libc::sched_setaffinity(0, size_of::<cpu_set_t>(), mask) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn exact(mask: &cpu_set_t) -> bool {
    let Ok(actual) = read_mask() else {
        return false;
    };
    // SAFETY: Both zero-padded bitmaps are initialized cpu_set_t values.
    unsafe { libc::CPU_EQUAL(mask, &actual) }
}

fn apply(mask: &cpu_set_t) -> io::Result<bool> {
    let Ok(original) = read_mask() else {
        return Ok(false);
    };
    if set(mask).is_err() {
        return Ok(false);
    }
    if exact(mask) {
        return Ok(true);
    }
    // A cgroup or hotplug can intersect the requested set and still return
    // success. Restore the inherited policy before reporting a fallback.
    set(&original)?;
    if !exact(&original) {
        return Err(io::Error::from_raw_os_error(libc::EAGAIN));
    }
    Ok(false)
}

pub(super) fn prepare(mask: Option<&cpu_set_t>, fd: Option<RawFd>) -> io::Result<()> {
    // SAFETY: The child is not a process group leader yet. setsid has
    // no memory operands and cannot change any other process's session.
    if unsafe { libc::setsid() } < 0 {
        return Err(io::Error::last_os_error());
    }
    if let (Some(mask), Some(fd)) = (mask, fd) {
        let result = u8::from(apply(mask)?);
        loop {
            // SAFETY: The parent's sender remains open through spawn. The
            // one-byte payload is live and cannot fill a fresh socketpair.
            let n = unsafe {
                libc::send(
                    fd,
                    (&result as *const u8).cast(),
                    1,
                    libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
                )
            };
            if n == 1 {
                break;
            }
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EINTR) {
                return Err(e);
            }
        }
    }
    Ok(())
}
