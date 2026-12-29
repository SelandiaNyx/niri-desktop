//! Read window names only after an explicit selection request. The resulting
//! options have no Debug or serialization implementation. Only the approved
//! window ID or output name crosses the wire, never a window title.

use std::collections::HashSet;

use super::{CastIssue, CastPlan, CastReview, Edit, NiriCastTarget, NiriClient};
use crate::niri::{NiriOutput, NiriWindow};
use crate::text_sanitize::is_bidi_or_invisible_format;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ChoiceKind {
    Window,
    Output,
}

/// Display-only information. The stable ID remains visible even if the UI
/// shortens a long name or removes untrusted directional controls.
pub enum ChoiceLabel<'a> {
    Window {
        id: u64,
        app_id: Option<&'a str>,
        title: Option<&'a str>,
    },
    Output {
        name: &'a str,
    },
}

#[derive(Clone)]
pub struct CastChoice {
    review: CastReview,
    target: Identity,
}

impl CastChoice {
    pub fn label(&self) -> ChoiceLabel<'_> {
        match &self.target {
            Identity::Window {
                id, app_id, title, ..
            } => ChoiceLabel::Window {
                id: *id,
                app_id: app_id.as_deref(),
                title: title.as_deref(),
            },
            Identity::Output { name, .. } => ChoiceLabel::Output { name },
        }
    }

    pub fn prepare(&self) -> CastPlan {
        CastPlan {
            source: self.review.clone(),
            edit: Edit::Share(self.target.clone()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Identity {
    Window {
        id: u64,
        pid: Option<i32>,
        workspace: Option<u64>,
        app_id: Option<String>,
        title: Option<String>,
    },
    Output {
        name: String,
        make: String,
        model: String,
        serial: Option<String>,
        physical_size: Option<[u32; 2]>,
    },
}

impl Identity {
    fn window(item: NiriWindow) -> Option<Self> {
        // Focus and geometry may change merely by presenting the chooser.
        // A title, app, process or workspace change needs another review.
        if item
            .pid
            .is_some_and(|pid| pid <= 0 || pid as u32 == std::process::id())
            || item.title.as_ref().is_some_and(|s| s.len() > 4096)
            || item.app_id.as_ref().is_some_and(|s| s.len() > 512)
        {
            return None;
        }
        Some(Self::Window {
            id: item.id,
            pid: item.pid,
            workspace: item.workspace_id,
            app_id: item.app_id,
            title: item.title,
        })
    }

    fn output(key: &str, item: NiriOutput) -> Option<Self> {
        if !valid_connector(key)
            || key != item.name
            || !item
                .logical
                .as_ref()
                .is_some_and(|geometry| geometry.has_valid_geometry())
            || item.current_mode.is_none_or(|i| i >= item.modes.len())
        {
            return None;
        }
        Some(Self::Output {
            name: item.name,
            make: item.make,
            model: item.model,
            serial: item.serial,
            physical_size: item.physical_size,
        })
    }

    pub(super) fn target(&self) -> NiriCastTarget {
        match self {
            Self::Window { id, .. } => NiriCastTarget::Window { id: *id },
            Self::Output { name, .. } => NiriCastTarget::Output { name: name.clone() },
        }
    }

    pub(super) async fn check(&self, client: &NiriClient) -> Result<(), CastIssue> {
        let choice = match self {
            Self::Window { .. } => ChoiceKind::Window,
            Self::Output { .. } => ChoiceKind::Output,
        };
        enumerate(client, choice)
            .await?
            .contains(self)
            .then_some(())
            .ok_or(CastIssue::Changed)
    }
}

pub(super) fn valid_connector(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 128
        && name.trim() == name
        && !name
            .chars()
            .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

async fn enumerate(client: &NiriClient, kind: ChoiceKind) -> Result<Vec<Identity>, CastIssue> {
    let map_error = |_| CastIssue::Unavailable;
    match kind {
        ChoiceKind::Window => {
            let mut list = client.windows().await.map_err(map_error)?;
            let mut seen = HashSet::new();
            if list.len() > 512 || list.iter().any(|item| !seen.insert(item.id)) {
                return Err(CastIssue::Unsupported);
            }
            list.sort_by_key(|item| item.id);
            Ok(list.into_iter().filter_map(Identity::window).collect())
        }
        ChoiceKind::Output => {
            let map = client.outputs().await.map_err(map_error)?;
            // Niri output matching can ignore ASCII case. Ambiguous hardware
            // names must not let a reviewed selection bind to another output.
            let mut seen = HashSet::new();
            if map.len() > 128
                || map
                    .values()
                    .any(|item| !seen.insert(item.name.to_ascii_lowercase()))
            {
                return Err(CastIssue::Unsupported);
            }
            for item in map.values() {
                let full = format!(
                    "{} {} {}",
                    item.make,
                    item.model,
                    item.serial.as_deref().unwrap_or("Unknown")
                );
                if seen.contains(&full.to_ascii_lowercase())
                    && !full.eq_ignore_ascii_case(&item.name)
                {
                    return Err(CastIssue::Unsupported);
                }
            }
            let mut list = map.into_iter().collect::<Vec<_>>();
            list.sort_by(|a, b| a.0.cmp(&b.0));
            Ok(list
                .into_iter()
                .filter_map(|(key, item)| Identity::output(&key, item))
                .collect())
        }
    }
}

impl CastReview {
    pub async fn choices(&self, kind: ChoiceKind) -> Result<Vec<CastChoice>, CastIssue> {
        self.check_feed()?;
        if !self.can_switch() {
            return Err(CastIssue::Unsupported);
        }
        self.socket.check().await?;
        let list = enumerate(&self.socket.client(), kind).await?;
        self.socket.check().await?;
        Ok(list
            .into_iter()
            .map(|target| CastChoice {
                review: self.clone(),
                target,
            })
            .collect())
    }
}
