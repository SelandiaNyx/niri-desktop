//! Pure derivation of visual authentication state and PAM banner metadata for `wayland_greeter`.
//!
//! - **Owns**: `compute_auth_visual_state` and `compute_pam_banner`.
//! - **Does NOT own**: Mutable `GreeterState` transitions (`auth_flow`) or Cairo/Pango drawing and
//!   Bidi/control sanitization (handled in `crate::renderer`).
//! - **Safety & isolation**: Zero-GTK; honors `theme.reduced_motion` with deterministic static
//!   phases and zero shake offset, and uses `saturating_duration_since` so clock jitter never
//!   panics.

use std::time::Instant;

use niridesk_design::ResolvedTheme;
use niridesk_lock::security::SecretPasswordBuffer;

use super::super::shm_surface::{ActivePamChallenge, ERROR_BANNER_DURATION, SHAKE_DURATION};
use crate::ipc::AuthMessageType;
use crate::renderer::{GreeterAuthVisualState, PamBanner, compute_error_shake_px};

#[allow(clippy::too_many_arguments)] // Pure state projection taking explicit borrowed auth/session fields (12 > 7).
pub(in crate::wayland_greeter) fn compute_auth_visual_state<'a>(
    now: Instant,
    theme: &ResolvedTheme,
    starting_session: bool,
    verifying: bool,
    verifying_started: Option<Instant>,
    verifying_char_count: usize,
    active_challenge: Option<&'a ActivePamChallenge>,
    error_started: Option<Instant>,
    failed_attempts: u32,
    error_detail: Option<&'a str>,
    password: &SecretPasswordBuffer,
    start_instant: Instant,
) -> GreeterAuthVisualState<'a> {
    if starting_session {
        let phase = if theme.reduced_motion {
            0.5
        } else {
            verifying_started
                .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                .unwrap_or(0.0)
                .fract()
        };
        return GreeterAuthVisualState::StartingSession {
            spinner_phase: phase,
        };
    }

    if verifying {
        let phase = if theme.reduced_motion {
            0.5
        } else {
            verifying_started
                .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                .unwrap_or(0.0)
                .fract()
        };
        return GreeterAuthVisualState::Verifying {
            char_count: verifying_char_count,
            spinner_phase: phase,
        };
    }

    if let Some(challenge) = active_challenge
        && challenge.prompt_type == AuthMessageType::Visible
    {
        return GreeterAuthVisualState::TypingVisible {
            prompt: &challenge.prompt,
            text: &challenge.visible_text,
        };
    }

    if let Some(err_t0) = error_started {
        let elapsed = now.saturating_duration_since(err_t0);
        if elapsed < ERROR_BANNER_DURATION {
            let shake = compute_error_shake_px(
                elapsed.as_secs_f64(),
                SHAKE_DURATION.as_secs_f64(),
                theme.reduced_motion,
            );
            return GreeterAuthVisualState::Error {
                failed_attempts,
                shake_offset_px: shake,
                detail: error_detail,
            };
        }
    }

    if !password.is_empty() {
        GreeterAuthVisualState::TypingSecret {
            char_count: password.char_count(),
        }
    } else {
        let breath = if theme.reduced_motion {
            0.25
        } else {
            (now.saturating_duration_since(start_instant).as_secs_f64() / 3.8).fract()
        };
        GreeterAuthVisualState::Idle {
            breath_phase: breath,
        }
    }
}

pub(in crate::wayland_greeter) fn compute_pam_banner(
    active_challenge: Option<&ActivePamChallenge>,
) -> Option<PamBanner<'_>> {
    let challenge = active_challenge?;
    if let Some(banner) = challenge.banner.as_deref().filter(|s| !s.trim().is_empty()) {
        return Some(PamBanner {
            kind: AuthMessageType::Info,
            message: banner,
        });
    }
    if !challenge.prompt.trim().is_empty() {
        return Some(PamBanner {
            kind: challenge.prompt_type,
            message: &challenge.prompt,
        });
    }
    None
}
