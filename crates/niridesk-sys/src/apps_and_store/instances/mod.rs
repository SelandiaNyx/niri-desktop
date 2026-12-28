//! Verified desktop application windows. Niri supplies window IDs and owning
//! PIDs. A unique desktop identity plus the actual executable and a live user
//! process are required before offering controls. Search scores, titles, command
//! lines and the currently focused window never authorize an action.

mod actions;
mod matching;
#[cfg(test)]
mod tests;

use niridesk_process::{ProcessTarget, TargetError, ThreadChange};
use thiserror::Error;

use super::DesktopAppEntry;
use crate::niri::NiriClient;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    desktop_id: String,
    id: u64,
    app_id: String,
    process: ProcessTarget,
}

/// Only the inspection path creates these handles. Recheck before every
/// action. A title change is expected while a document is being edited.
#[derive(Clone, Debug)]
pub struct AppWindow {
    key: Key,
    title: String,
    focused: bool,
}

impl AppWindow {
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn pid(&self) -> i32 {
        self.key.process.pid()
    }
    pub fn id(&self) -> u64 {
        self.key.id
    }
    pub fn focused(&self) -> bool {
        self.focused
    }
}

#[derive(Clone, Debug, Default)]
pub struct AppWindows {
    pub windows: Vec<AppWindow>,
    /// Windows using the application ID but lacking proof of ownership.
    pub unverified: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowAction {
    Focus,
    RequestClose,
    ApplySavedCpu(Vec<u32>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowResult {
    Focused,
    Closed,
    /// A close request can open the application's unsaved-work dialog.
    Pending,
    Affinity(ThreadChange),
}

#[derive(Debug, Error)]
pub enum WindowError {
    #[error("compositor unavailable")]
    Unavailable,
    #[error("window or launch entry changed")]
    Changed,
    #[error("could not verify the action result")]
    Unconfirmed,
    #[error("saved application CPU preference unavailable or changed")]
    Preference,
    #[error(transparent)]
    Process(#[from] TargetError),
}

pub use actions::control_app_window;

/// Background-only. An unavailable compositor never blocks launching an app
/// or editing its preferences. Keep metadata I/O off the async reactor too.
pub async fn inspect_app_windows(
    client: &NiriClient,
    selected: &DesktopAppEntry,
) -> Result<AppWindows, WindowError> {
    let (windows, catalog) = tokio::join!(
        client.windows(),
        tokio::task::spawn_blocking(super::scan_desktop_apps)
    );
    let windows = windows.map_err(|_| WindowError::Unavailable)?;
    let catalog = catalog.map_err(|_| WindowError::Unavailable)?;
    let app = selected.clone();
    tokio::task::spawn_blocking(move || matching::resolve(&app, &catalog, &windows))
        .await
        .map_err(|_| WindowError::Unavailable)?
}
