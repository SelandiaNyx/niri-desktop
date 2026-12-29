//! Shared Tokio <-> GLib async bridge, `<10ms` fast baseline state loader, async background
//! system hydrator, 9-app theme persister, and `niridesk-shell.sock` IPC dispatcher.
//!
//! Coordinates `theme_config`, `init_and_ipc`, `sync_persist`, and `hydrate`.

pub(crate) mod applications;
mod hydrate;
mod init_and_ipc;
mod sync_persist;
mod theme_config;

#[cfg(test)]
mod tests;

pub use hydrate::primary_niri_output;
pub(crate) use init_and_ipc::StudioWorkers;
pub use init_and_ipc::{StudioInitialData, StudioRuntime};
pub(crate) use sync_persist::appearance::{
    AppearanceAsset, AppearanceEditor, AppearanceStatus, inspect_publication, inspect_subscriptions,
};
pub(crate) use sync_persist::locale_timezone::{LanguageEdit, language_error, preview_message};
pub(crate) use sync_persist::night_light::{NightControl, NightStatus, NightView};
pub use sync_persist::write_json_atomic;
pub use theme_config::ActiveThemeConfig;
