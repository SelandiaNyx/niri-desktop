//! Serialized Studio requests. The Shell verifies a revision, selects from
//! its own library and waits for a real renderer acknowledgement. An apply
//! or retry replays a document without writing it. A manual choice and a
//! playlist step publish their selection only after presentation.

use niridesk_ipc::{
    DaemonResponse, WallpaperResult as Failure,
    protocol::{WallpaperIntent as Intent, WallpaperPresentation as Presentation},
};
use niridesk_sys::wallpaper_engine::{
    RuntimeLayout, WallpaperDocument, WallpaperError, WallpaperKind,
};
use tokio::sync::oneshot;

use super::{WallpaperEnv, WallpaperWorker};
use crate::state::{UiEvent, WallpaperChoice};

type Outcome = Result<Presentation, Failure>;

fn rejected(err: WallpaperError) -> Failure {
    match err {
        WallpaperError::RendererBusy => Failure::Blocked,
        WallpaperError::OutputTopologyPending | WallpaperError::RendererUnconfirmed => Failure::Unconfirmed,
        WallpaperError::InvalidConfig(_) => Failure::Preferences,
        _ => Failure::Failed,
    }
}

pub(super) async fn current(document: &WallpaperDocument) -> bool {
    let copy = document.clone();
    matches!(
        tokio::task::spawn_blocking(move || copy.is_current()).await,
        Ok(Ok(true))
    )
}

/// Shell telemetry and Studio's fresh Niri query must describe the same
/// whole desktop. Reject aliases, duplicates and unsorted wire input. A
/// renderer still checks real Wayland outputs after this comparison.
pub(super) fn matches_outputs(expected: &[String], connected: &[String]) -> bool {
    let mut live = connected.to_vec();
    live.sort_unstable();
    !expected.is_empty()
        && expected == live
        && expected.windows(2).all(|pair| pair[0] < pair[1])
        && expected.iter().all(|name| niridesk_ipc::wallpaper::ManagedOutput::concrete_name(name))
}

impl WallpaperWorker {
    pub(super) fn prepare_policy(&mut self, env: &WallpaperEnv<'_>) {
        self.controller.prepare_policy(
            env.occluded,
            env.audio_snap,
            env.perf_mode,
            env.gaming_pause_wallpaper,
            env.gaming_mute_wallpaper,
        );
    }

    pub(super) fn remember_presentation(&mut self) {
        self.topology.installed();
        // A late boot scan must not overwrite a newer explicit selection.
        self.boot_retry_left = 0;
        self.boot_done = true;
        self.layout_revision = None;
        self.presented = self.controller.state().selection.clone();
    }

    pub(in crate::backend) async fn reviewed(
        &mut self,
        revision: [u8; 32],
        intent: Intent,
        reply: oneshot::Sender<DaemonResponse>,
        env: &WallpaperEnv<'_>,
    ) {
        if self.ephemeral || reply.is_closed() {
            return;
        }
        let Ok(document) = self.controller.read_preferences().await else {
            let _ = reply.send(Failure::Preferences.response());
            return;
        };
        if revision != document.revision() {
            let _ = reply.send(Failure::Preferences.response());
            return;
        }
        if reply.is_closed() {
            return;
        }
        // Once the renderer has been asked to switch, finish the handoff.
        // A timeout never causes a second submission or a second step.
        let result = self.apply_review(document, intent, env).await;
        let response = match result {
            Ok(presentation) => match self.controller.reviewed().cloned() {
                Some(saved) if current(&saved).await => DaemonResponse::WallpaperApplied {
                    requested: revision,
                    current: saved.revision(),
                    presentation,
                },
                _ => Failure::Unconfirmed.response(),
            },
            Err(reason) => reason.response(),
        };
        let _ = reply.send(response);
    }

    pub(super) async fn apply_review(
        &mut self,
        document: WallpaperDocument,
        intent: Intent,
        env: &WallpaperEnv<'_>,
    ) -> Outcome {
        match &intent {
            Intent::Layout { outputs } if !matches_outputs(outputs, &env.connected) => {
                return Err(Failure::Unconfirmed);
            }
            Intent::Apply | Intent::Preferences if RuntimeLayout::requested(&document) => {
                return Err(Failure::Independent);
            }
            _ => {}
        }
        let choice = match intent {
            Intent::Choose { path } => Some(WallpaperChoice::Path(path)),
            Intent::Next => Some(WallpaperChoice::Next { catalog: None }),
            _ => return self.apply_operation(document, None, intent == Intent::Preferences, env).await,
        };
        self.apply_operation(document,choice,false,env).await
    }

    /// Every caller uses the same provisional policy. A failed legacy
    /// choice must not silently unmute or resume the old wallpaper.
    pub(super) async fn apply_operation(
        &mut self,
        document: WallpaperDocument,
        choice: Option<WallpaperChoice>,
        prefer_live: bool,
        env: &WallpaperEnv<'_>,
    ) -> Outcome {
        if !current(&document).await {return Err(Failure::Preferences);}
        let previous = self.controller.reviewed().cloned();
        let actual = self.controller.state().clone();
        self.controller
            .adopt_preferences(document.clone())
            .map_err(rejected)?;
        self.prepare_policy(env);
        let result = match choice {
            Some(choice) => self.choose(choice, env).await,
            None => self.apply_saved(&document, prefer_live, env).await,
        };
        if matches!(
            result,
            Err(Failure::Failed
                | Failure::Blocked
                | Failure::Empty
                | Failure::Independent
                | Failure::Preferences)
        ) {
            // The installed mode still owns its policy on explicit rejection.
            // Never issue a compensating Load on an uncertain response.
            self.controller.restore_preferences(previous, actual);
            self.controller.retain_restrictions(&document);
            self.prepare_policy(env);
        } else if result == Err(Failure::Unconfirmed) {
            // The previous surface may still be active. Neither policy
            // refresh nor a late startup notification may make it louder.
            let live = self.controller.state_mut();
            live.manual_paused |= actual.manual_paused;
            live.audio.muted |= actual.audio.muted;
            live.audio.volume = live.audio.volume.min(actual.audio.volume);
            self.presented = None;
            self.layout_revision = None;
            self.boot_done = true;
            self.boot_retry_left = 0;
            self.topology.installed();
        }
        result
    }

    async fn choose(&mut self, choice: WallpaperChoice, env: &WallpaperEnv<'_>) -> Outcome {
        match self.submit_choice(choice, env).await {
            Failure::Accepted => Ok(Presentation::Global),
            reason => Err(reason),
        }
    }

    pub(super) async fn install_layout(
        &mut self,
        document: &WallpaperDocument,
        env: &WallpaperEnv<'_>,
    ) -> Result<Presentation, WallpaperError> {
        let items = self.library.read().await.items.clone();
        let layout = self
            .controller
            .apply_output_layout(document, &env.connected, &items)
            .await?;
        self.layout_revision = Some(document.revision());
        self.publish_layout(&layout);
        self.boot_done = true;
        self.presented = None;
        Ok(Presentation::Independent {
            active: layout.outputs.len() as u32,
            offline: layout.disconnected.len() as u32,
        })
    }

    pub(super) async fn apply_saved(
        &mut self,
        document: &WallpaperDocument,
        prefer_live: bool,
        env: &WallpaperEnv<'_>,
    ) -> Outcome {
        if RuntimeLayout::requested(document) {
            return self.install_layout(document, env).await.map_err(rejected);
        }
        let selected = document.values().selection.as_ref();
        if prefer_live
            && !self.controller.has_output_layout()
            && self.presented.as_ref() == selected
        {
            return match self.push_display(env).await {
                Failure::DisplayAccepted => Ok(Presentation::Display),
                reason => Err(reason),
            };
        }
        let Some(selection) = selected else {
            if !current(document).await {
                return Err(Failure::Preferences);
            }
            self.controller
                .apply_default_backdrop()
                .await
                .map_err(rejected)?;
            self.remember_presentation();
            let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: None,
                external_active: false,
                fallback_notice: None,
            });
            return Ok(Presentation::Preferences);
        };
        let (item, assets) = self.resolve_item_and_assets(&selection.path).await;
        let item = item.ok_or(Failure::Empty)?;
        // A stored preview is never permission to start a video, even if
        // a library entry with the same key has since changed its type.
        if !matches!(
            (selection.mode.as_str(), item.kind),
            ("live" | "video", WallpaperKind::Video)
                | (
                    "preview" | "image",
                    WallpaperKind::Image | WallpaperKind::Scene | WallpaperKind::Web
                )
        ) {
            return Err(Failure::Failed);
        }
        if !current(document).await {
            return Err(Failure::Preferences);
        }
        let display = document
            .values()
            .effective_display_for_output(Some(&item.canonical_key), None);
        let action = self
            .apply_checked(
                &item,
                env.global_target(item.kind),
                env.primary_dims,
                assets.as_deref(),
            )
            .await
            .map_err(rejected)?;
        self.remember_presentation();
        self.presented = Some(selection.clone());
        let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(display));
        action.publish(&self.ui_tx);
        Ok(Presentation::Global)
    }
}
