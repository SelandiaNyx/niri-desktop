//! Pure constants, state enums, and click/transport resolvers for `DynamicIslandSurface`.

use niridesk_ipc::MediaCommand;

/// Relative seek step (`±15 seconds`) used for Rewind / Fast-Forward while media is playing.
pub const ISLAND_SEEK_STEP_SECS: i64 = 15;
pub const ISLAND_SEEK_STEP_US: i64 = ISLAND_SEEK_STEP_SECS * 1_000_000;

pub(super) const ISLAND_ART_SIZE_PX: i32 = 52;
pub(super) const ISLAND_WIDTH_PX: i32 = 368;

/// Adaptive action bound to the left & right transport buttons depending on playback status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandSideAction {
    /// Active while `MprisPlaybackStatus::Playing`: rewind / fast-forward by `±15s`.
    SeekRelativeUs(i64),
    /// Active while `MprisPlaybackStatus::Paused` or `Stopped`: switch Previous / Next track.
    TrackStep(MediaCommand),
}

/// Pure resolver mapping current playback status onto the flanking `(left, right)` transport actions.
///
/// - **Playing**: `(Rewind -15s, Forward +15s)`
/// - **Paused / Stopped**: `(Previous, Next)`
pub const fn resolve_island_side_actions(
    playing: bool,
) -> (IslandSideAction, IslandSideAction) {
    if playing {
        (
            IslandSideAction::SeekRelativeUs(-ISLAND_SEEK_STEP_US),
            IslandSideAction::SeekRelativeUs(ISLAND_SEEK_STEP_US),
        )
    } else {
        (
            IslandSideAction::TrackStep(MediaCommand::Previous),
            IslandSideAction::TrackStep(MediaCommand::Next),
        )
    }
}

/// How the Dynamic Island was expanded (governs hover auto-collapse vs pinned click focus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandOpenTrigger {
    /// Expanded by hovering/focusing the collapsed rail media pill (auto-collapses on pointer leave).
    Hover,
    /// Expanded explicitly by clicking the pill or pressing `Mod+M` (pinned until click-outside / Esc / re-click).
    PinnedClick,
}

/// Click-on-rail-pill resolution against current open state & trigger age so a click immediately
/// after hover-expand promotes to `PinnedClick` instead of slamming shut in the user's face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandPillClickOutcome {
    OpenPinned,
    PromoteHoverToPinned,
    Close,
}

/// Minimum age (`ms`) a hover-expanded island must stay open before clicking the rail pill closes
/// it rather than promoting it to pinned interactive mode.
pub const HOVER_CLICK_PROMOTE_WINDOW_MS: u64 = 550;

pub const fn resolve_rail_pill_click(
    is_open: bool,
    trigger: Option<IslandOpenTrigger>,
    opened_elapsed_ms: u64,
) -> IslandPillClickOutcome {
    if !is_open {
        return IslandPillClickOutcome::OpenPinned;
    }
    match trigger {
        Some(IslandOpenTrigger::Hover) if opened_elapsed_ms < HOVER_CLICK_PROMOTE_WINDOW_MS => {
            IslandPillClickOutcome::PromoteHoverToPinned
        }
        _ => IslandPillClickOutcome::Close,
    }
}
