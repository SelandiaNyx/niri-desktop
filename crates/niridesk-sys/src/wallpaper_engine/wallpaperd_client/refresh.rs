//! Read back a pinned installation across output changes. The result is
//! a snapshot, never permission to claim a process, select other media or
//! write preferences. Retry tokens deliberately omit failed attempt numbers.

mod mirror;
#[cfg(test)]
mod tests;
pub(super) use mirror::{Binding, Surface};

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use super::super::WallpaperError;
use super::WallpaperdSession;
use WallpaperError::{RendererBusy, RendererRejected, RendererUnconfirmed};
use niridesk_ipc::wallpaper::{ManagedOutput, ManagedState, WallpaperdClient};

/// The caller can coalesce repeated compositor events by comparing changes.
/// Waiting means that the two views of the topology do not yet agree, or
/// that there is no connected output on which to display a wallpaper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputRefresh {
    Inactive,
    Waiting,
    Current,
    Reapply(OutputChange),
}

/// A non-serializable identity. Never compare a PID or generation alone.
/// Holding the Arc keeps this identity unique even if the controller was
/// dropped and its replacement reports an identical set of numbers.
#[derive(Clone)]
pub struct OutputChange {
    installation: Arc<()>,
    pid: u32,
    installed: u64,
    independent: bool,
    targets: Vec<ManagedOutput>,
}

impl fmt::Debug for OutputChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputChange")
            .field("generation", &self.installed)
            .field("independent", &self.independent)
            .field("outputs", &self.targets.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for OutputChange {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.installation, &other.installation)
            && self.pid == other.pid
            && self.installed == other.installed
            && self.independent == other.independent
            && self.targets == other.targets
    }
}

impl Eq for OutputChange {}

impl OutputChange {
    /// Follow the last confirmed presentation, including an explicit
    /// temporary mirror while independent preferences are still on disk.
    pub fn is_independent(&self) -> bool {
        self.independent
    }

    pub(crate) fn targets(&self) -> &[ManagedOutput] {
        &self.targets
    }

    pub(in crate::wallpaper_engine) fn bound_state(
        &self,
        session: &WallpaperdSession,
    ) -> Result<ManagedState, WallpaperError> {
        if !Arc::ptr_eq(&self.installation, &session.installation)
            || self.independent != session.is_batch()
        {
            return Err(RendererBusy);
        }
        let known = session.installed_state()?;
        if known.daemon_pid != self.pid || known.installed != Some(self.installed) {
            return Err(RendererBusy);
        }
        Ok(known)
    }

    pub(super) async fn matches(&self, client: &WallpaperdClient, known: ManagedState) -> bool {
        client
            .managed_outputs()
            .await
            .is_ok_and(|(state, layout)| state == known && layout == self.targets)
    }
}

pub(crate) fn concrete(name: &str) -> bool {
    ManagedOutput::concrete_name(name)
        && !name
            .chars()
            .any(crate::text_sanitize::is_bidi_or_invisible_format)
}

impl WallpaperdSession {
    /// Require both a saved installation and its original live pidfd. A
    /// stopped session must not turn into an unbound client for a new peer.
    pub(super) fn installed_state(&self) -> Result<ManagedState, WallpaperError> {
        let known = if let Some(active) = &self.active {
            let binding = active.binding.as_ref().ok_or(RendererUnconfirmed)?;
            self.managed.filter(|state| {
                state.daemon_pid == active.pid
                    && state.installed == Some(binding.installed)
                    && !state.pending()
            })
        } else {
            self.active_batch_receipt().map(|(state, _)| state)
        }
        .ok_or(RendererUnconfirmed)?;
        self.instance
            .as_ref()
            .ok_or(RendererBusy)?
            .peer()
            .verify(known.daemon_pid)
            .map_err(|_| RendererBusy)?;
        Ok(known)
    }

    pub(crate) async fn output_refresh(
        &self,
        connected: &[String],
    ) -> Result<OutputRefresh, WallpaperError> {
        if !self.is_active()
            || self
                .active
                .as_ref()
                .is_some_and(|active| active.output_name.is_some())
        {
            return Ok(OutputRefresh::Inactive);
        }
        let mut expected = BTreeSet::new();
        for name in connected {
            if !concrete(name) || !expected.insert(name.as_str()) {
                return Err(RendererRejected);
            }
        }
        let known = self.installed_state()?;
        if expected.is_empty() {
            return Ok(OutputRefresh::Waiting);
        }
        let (observed, unchanged) = if let Some(active) = &self.active {
            let observed = self.observed_outputs(known).await?;
            let unchanged = active.matches_mirror(&observed)?;
            (observed, unchanged)
        } else {
            let observed = self.current_batch_outputs().await?;
            let (_, entries) = self.active_batch_receipt().ok_or(RendererUnconfirmed)?;
            let unchanged = observed
                .iter()
                .map(|(target, _)| target)
                .eq(entries.iter().map(|entry| &entry.target));
            (observed, unchanged)
        };
        // The compositor and daemon use separate Wayland connections.
        // Never base a batch on their intersection or an enumeration index.
        if observed
            .iter()
            .map(|(target, _)| target.name.as_str())
            .ne(expected)
        {
            return Ok(OutputRefresh::Waiting);
        }
        if unchanged && observed.iter().all(|(_, out)| out.active_path.is_some()) {
            return Ok(OutputRefresh::Current);
        }
        Ok(OutputRefresh::Reapply(OutputChange {
            installation: Arc::clone(&self.installation),
            pid: known.daemon_pid,
            installed: known.installed.ok_or(RendererUnconfirmed)?,
            independent: self.is_batch(),
            targets: observed.into_iter().map(|(target, _)| target).collect(),
        }))
    }
}
