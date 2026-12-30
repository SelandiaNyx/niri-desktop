//! Correlate Shell wallpaper requests and replies without changing the bincode layout.
//! These outcomes describe one request to the desktop. They neither manipulate a
//! renderer nor assert that a particular monitor has scanned out the new pixels.

use crate::{DaemonRequest, DaemonResponse, ErrorCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperResult {
    Accepted,
    DisplayAccepted,
    Blocked,
    Empty,
    Failed,
    Preferences,
    Unsaved,
    Independent,
    Unconfirmed,
}

impl WallpaperResult {
    pub fn response(self) -> DaemonResponse {
        let error = match self {
            Self::Accepted => {
                return DaemonResponse::Ack {
                    message: "wallpaper_accepted".into(),
                };
            }
            Self::DisplayAccepted => {
                return DaemonResponse::Ack {
                    message: "wallpaper_display_accepted".into(),
                };
            }
            Self::Blocked => "wallpaper_blocked",
            Self::Empty => "wallpaper_empty",
            Self::Failed => "wallpaper_rejected",
            Self::Preferences => "wallpaper_preferences",
            Self::Unsaved => "wallpaper_unsaved",
            Self::Independent => "wallpaper_independent",
            Self::Unconfirmed => "wallpaper_unconfirmed",
        };
        DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: error.into(),
        }
    }

    /// Older Shell releases replied immediately on enqueue. An optimistic,
    /// unrelated or malformed acknowledgment is never proof of completion.
    pub fn classify(call: &DaemonRequest, reply: &DaemonResponse) -> Self {
        use DaemonRequest::{WallpaperCycle, WallpaperReloadDisplay, WallpaperSet};
        if !matches!(
            call,
            WallpaperSet { .. } | WallpaperCycle | WallpaperReloadDisplay | DaemonRequest::WallpaperReviewed { .. }
        ) {
            return Self::Unconfirmed;
        }
        match reply {
            DaemonResponse::Ack { message } => match (call, message.as_str()) {
                (WallpaperSet { .. } | WallpaperCycle, "wallpaper_accepted") => Self::Accepted,
                (WallpaperReloadDisplay, "wallpaper_display_accepted") => Self::DisplayAccepted,
                _ => Self::Unconfirmed,
            },
            DaemonResponse::Error { code, message } => match message.as_str() {
                "wallpaper_blocked" => Self::Blocked,
                "wallpaper_empty" => Self::Empty,
                "wallpaper_rejected" => Self::Failed,
                "wallpaper_preferences" => Self::Preferences,
                "wallpaper_unsaved" => Self::Unsaved,
                "wallpaper_independent" => Self::Independent,
                _ if *code == ErrorCode::InvalidArgument => Self::Failed,
                _ => Self::Unconfirmed,
            },
            _ => Self::Unconfirmed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WallpaperResult::*;

    #[test]
    fn only_a_matching_completion_is_accepted() {
        let set = DaemonRequest::WallpaperSet {
            path: "/media/example".into(),
        };
        let cycle = DaemonRequest::WallpaperCycle;
        let reload = DaemonRequest::WallpaperReloadDisplay;
        for call in [&set, &cycle, &reload] {
            for failure in [Blocked, Empty, Failed, Preferences, Unsaved, Independent, Unconfirmed] {
                assert_eq!(
                    WallpaperResult::classify(call, &failure.response()),
                    failure
                );
            }
            for legacy in [
                "wallpaper updated",
                "wallpaper cycled",
                "wallpaper display updated",
                "ok",
            ] {
                let ack = DaemonResponse::Ack {
                    message: legacy.into(),
                };
                assert_eq!(WallpaperResult::classify(call, &ack), Unconfirmed);
            }
            let display = matches!(call, DaemonRequest::WallpaperReloadDisplay);
            assert_eq!(
                WallpaperResult::classify(call, &Accepted.response()),
                if display { Unconfirmed } else { Accepted }
            );
            assert_eq!(
                WallpaperResult::classify(call, &DisplayAccepted.response()),
                if display {
                    DisplayAccepted
                } else {
                    Unconfirmed
                }
            );
        }
        assert_eq!(
            WallpaperResult::classify(&DaemonRequest::Ping, &Accepted.response()),
            Unconfirmed
        );
    }
}
