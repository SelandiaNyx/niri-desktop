//! In-process stateful Mock NiriDesk Shell Daemon + isolated private activation-free `dbus-daemon`
//! hosting both `org.freedesktop.Notifications` and `org.kde.StatusNotifierWatcher`
//! (with `NameOwnerChanged` auto-pruning) for deterministic offline verification of `niridesk-ctl`
//! and all 5 stages of the Chaos Monkey Test Suite.
//!
//! - **Submodule layout**:
//!   - `state.rs` — `FaultInjection`, `MockDaemonState`, surface/clipboard/theme state helpers.
//!   - `dbus_mocks.rs` — Isolated private `dbus-daemon` Notifications & SNI Watcher harness.
//!   - `request_handler.rs` — `DaemonRequest` RPC handler for the mock IPC server.

mod dbus_mocks;
mod request_handler;
mod probes;
mod state;

pub use self::dbus_mocks::MockShellHarness;
pub use self::state::{
    FaultInjection, MockDaemonState, RegisteredMockSniItem, StoredClipboardItem,
};
