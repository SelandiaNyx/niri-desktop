//! Volatile secret zeroization and redacted ownership guard for PAM password buffers.
//!
//! Owns `secure_zero_slice` and `ZeroizingBytes` used by `pam::conv`, `pam::auth`, and the Polkit
//! agent helper to guarantee secret material is wiped even on error or cancelled futures.
//! Does NOT allocate C strings on the `libc` heap (`conv.rs`) or call `libpam.so` (`ffi.rs`).
//! Security invariants: writes use `ptr::write_volatile` followed by a `SeqCst` compiler fence so
//! LLVM cannot elide the wipe; `Debug` unconditionally redacts buffer contents.

use std::ptr;

pub(crate) fn secure_zero_slice(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid aligned mutable reference to a `u8` element.
        unsafe { ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Owned secret byte buffer that volatile-zeroes its contents on drop (even if an async future is cancelled).
pub(crate) struct ZeroizingBytes(Vec<u8>);

impl ZeroizingBytes {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for ZeroizingBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ZeroizingBytes([REDACTED])")
    }
}

impl Drop for ZeroizingBytes {
    fn drop(&mut self) {
        secure_zero_slice(&mut self.0);
    }
}
