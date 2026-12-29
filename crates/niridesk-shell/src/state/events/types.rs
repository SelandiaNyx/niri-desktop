//! Core shell credential wrapper and navigation/power mode enums (`events::types`).
//!
//! - **What this file owns**: `SecretBytes`, `zeroize_vec_capacity`, `QuickDeckSection`,
//!   `OmniMode`, and `PowerActionKind`.
//! - **Explicitly does NOT own**: GTK widget construction, IPC transport framing, or the
//!   high-level `UiEvent` / `BackendCommand` buses (`ui_event.rs`, `backend_command.rs`).
//! - **Safety invariants**: `SecretBytes::drop` calls `zeroize_vec_capacity`, scrubbing every
//!   byte in `0..buf.capacity()` (active and spare slots alike) via `ptr::write_volatile` +
//!   `SeqCst` compiler fence. `Debug` is always redacted; `Display`, `Deref`, and `PartialEq`
//!   are intentionally omitted to prevent accidental leakage or non-constant-time comparisons.

use niridesk_ipc::UiLocale;

/// Scrub every byte in `buf`'s live allocation (`0..buf.capacity()`), including spare capacity
/// left behind after any `truncate` or `clear`, using volatile writes and a `SeqCst` fence.
pub(super) fn zeroize_vec_capacity(buf: &mut Vec<u8>) {
    let cap = buf.capacity();
    let ptr = buf.as_mut_ptr();
    for offset in 0..cap {
        // SAFETY: `offset < buf.capacity()`, so `ptr.add(offset)` points within `buf`'s live
        // unique allocation (either initialized `u8` or spare `MaybeUninit<u8>` bytes). Writing
        // `0u8` via `write_volatile` prevents dead-store elimination and leaves no credential
        // fragments in freed heap memory or allocator caches; when `cap == 0`, the loop runs 0×.
        unsafe {
            std::ptr::write_volatile(ptr.add(offset), 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Redacted, volatile-zeroized-on-drop byte buffer for sensitive credentials (e.g. Polkit passwords).
#[derive(Clone, Default)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(crate) fn capacity(&self) -> usize { self.0.capacity() }

    pub(crate) fn as_bytes(&self) -> &[u8] { &self.0 }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Extract the inner `Vec<u8>`, leaving `self` empty without double-freeing.
    pub fn into_vec(mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

impl std::fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretBytes([REDACTED; {} bytes])", self.0.len())
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        zeroize_vec_capacity(&mut self.0);
    }
}

/// Quick Control Deck expandable section targeted when opening from Spatial Rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickDeckSection {
    None,
    Audio,
    Wifi,
    Bluetooth,
}

/// Omni-Ray active interactive mode (`Mod+Space` / `Mod+V`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OmniMode {
    #[default]
    Apps,
    Clipboard,
    Windows,
    Calc,
}

impl OmniMode {
    pub const ALL: [Self; 4] = [Self::Apps, Self::Clipboard, Self::Windows, Self::Calc];

    pub const fn next(self) -> Self {
        match self {
            Self::Apps => Self::Clipboard,
            Self::Clipboard => Self::Windows,
            Self::Windows => Self::Calc,
            Self::Calc => Self::Apps,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Apps => Self::Calc,
            Self::Clipboard => Self::Apps,
            Self::Windows => Self::Clipboard,
            Self::Calc => Self::Windows,
        }
    }

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Apps, UiLocale::ZhCn) => "应用",
            (Self::Clipboard, UiLocale::ZhCn) => "剪贴板",
            (Self::Windows, UiLocale::ZhCn) => "窗口",
            (Self::Calc, UiLocale::ZhCn) => "速算",
            (Self::Apps, UiLocale::EnUs) => "Apps",
            (Self::Clipboard, UiLocale::EnUs) => "Clipboard",
            (Self::Windows, UiLocale::EnUs) => "Windows",
            (Self::Calc, UiLocale::EnUs) => "Calculator",
        }
    }
}

/// Power overlay action choices (`L` / `S` / `E` / `R` / `P` and `1`..`5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerActionKind {
    Lock,
    Suspend,
    Logout,
    Reboot,
    PowerOff,
}

impl PowerActionKind {
    pub const ALL: [Self; 5] = [
        Self::Lock,
        Self::Suspend,
        Self::Logout,
        Self::Reboot,
        Self::PowerOff,
    ];

    pub const fn requires_confirmation(self) -> bool {
        matches!(self, Self::Logout | Self::Reboot | Self::PowerOff)
    }

    pub const fn key_badge(self) -> &'static str {
        match self {
            Self::Lock => "L",
            Self::Suspend => "S",
            Self::Logout => "E",
            Self::Reboot => "R",
            Self::PowerOff => "P",
        }
    }

    /// Strict single-language keycap badge (`01`..`05` in `ZhCn` so no bare Latin letters appear,
    /// `L`/`S`/`E`/`R`/`P` in `EnUs`; both key sets remain active in keyboard shortcuts).
    pub const fn display_badge(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Lock, UiLocale::ZhCn) => "01",
            (Self::Suspend, UiLocale::ZhCn) => "02",
            (Self::Logout, UiLocale::ZhCn) => "03",
            (Self::Reboot, UiLocale::ZhCn) => "04",
            (Self::PowerOff, UiLocale::ZhCn) => "05",
            (_, UiLocale::EnUs) => self.key_badge(),
        }
    }

    pub const fn title(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Lock, UiLocale::ZhCn) => "锁定屏幕",
            (Self::Suspend, UiLocale::ZhCn) => "待机睡眠",
            (Self::Logout, UiLocale::ZhCn) => "注销会话",
            (Self::Reboot, UiLocale::ZhCn) => "重新启动",
            (Self::PowerOff, UiLocale::ZhCn) => "关闭电源",
            (Self::Lock, UiLocale::EnUs) => "Lock Screen",
            (Self::Suspend, UiLocale::EnUs) => "Suspend",
            (Self::Logout, UiLocale::EnUs) => "Log Out",
            (Self::Reboot, UiLocale::EnUs) => "Reboot",
            (Self::PowerOff, UiLocale::EnUs) => "Power Off",
        }
    }

    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Lock => "system-lock-screen-symbolic",
            Self::Suspend => "weather-clear-night-symbolic",
            Self::Logout => "system-log-out-symbolic",
            Self::Reboot => "system-reboot-symbolic",
            Self::PowerOff => "system-shutdown-symbolic",
        }
    }
}
