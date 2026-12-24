//! Playlist interval/order/trigger enums and wallpaper library filtering.
//!
//! - **What this file owns**: `PlaylistInterval`, `PlaylistOrder`, `PlaylistTrigger`,
//!   `WallpaperLibraryFilter`, and `filter_wallpaper_items` (lowercases the query once per pass).
//! - **Fault-isolation invariants**: Steam Workshop age-rating filters apply strictly to
//!   Workshop items so local pictures/videos are never hidden by a Workshop rating preset.

use serde::{Deserialize, Serialize};

use super::super::scanner::{WallpaperItem, WallpaperSource};
use super::super::state::WallpaperRatingFilter;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistInterval {
    Min5,
    Min15,
    Min30,
    Hour1,
    CustomMinutes(u32),
}

impl PlaylistInterval {
    pub const fn minutes(self) -> u32 {
        match self {
            Self::Min5 => 5,
            Self::Min15 => 15,
            Self::Min30 => 30,
            Self::Hour1 => 60,
            Self::CustomMinutes(m) => {
                if m == 0 {
                    1
                } else {
                    m
                }
            }
        }
    }

    pub const fn duration_ms(self) -> u64 {
        (self.minutes() as u64).saturating_mul(60_000)
    }

    pub const fn from_minutes(minutes: u32) -> Self {
        match minutes {
            5 => Self::Min5,
            15 => Self::Min15,
            30 => Self::Min30,
            60 => Self::Hour1,
            other => Self::CustomMinutes(if other == 0 { 15 } else { other }),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistOrder {
    #[default]
    Sequential,
    Shuffle,
}

impl PlaylistOrder {
    pub fn from_legacy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "shuffle" | "random" => Self::Shuffle,
            _ => Self::Sequential,
        }
    }

    pub const fn as_legacy_str(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::Shuffle => "random",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistTrigger {
    #[default]
    Timer,
    Finished,
}

impl PlaylistTrigger {
    pub fn from_legacy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "finished" | "eof" | "playback_end" | "after_playback" => Self::Finished,
            _ => Self::Timer,
        }
    }

    pub const fn as_legacy_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Finished => "finished",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperLibraryFilter {
    pub kind: Option<super::super::scanner::WallpaperKind>,
    #[serde(default)]
    pub source: Option<WallpaperSource>,
    pub aspect: Option<super::super::scanner::AspectCategory>,
    pub favorites_only: bool,
    pub query: String,
}

impl WallpaperLibraryFilter {
    pub fn matches(&self, item: &WallpaperItem, rating_filter: &WallpaperRatingFilter) -> bool {
        let q_lower = self.query.trim().to_lowercase();
        self.matches_with_lower_query(item, rating_filter, &q_lower)
    }

    pub(super) fn matches_with_lower_query(
        &self,
        item: &WallpaperItem,
        rating_filter: &WallpaperRatingFilter,
        q_lower: &str,
    ) -> bool {
        if self.favorites_only && !item.favorite {
            return false;
        }
        if let Some(k) = self.kind
            && item.kind != k
        {
            return false;
        }
        if let Some(src) = self.source
            && item.source != src
        {
            return false;
        }
        if let Some(a) = self.aspect
            && item.aspect != a
        {
            return false;
        }

        // Steam Workshop age-rating filters apply strictly to subscribed Workshop items so
        // user-selected local pictures/videos are never hidden by a Workshop rating preset.
        if item.source == WallpaperSource::SteamWorkshop {
            match item.content_rating.to_ascii_lowercase().as_str() {
                "everyone" => {
                    if !rating_filter.everyone {
                        return false;
                    }
                }
                "questionable" => {
                    if !rating_filter.questionable {
                        return false;
                    }
                }
                "mature" | "adult" => {
                    if !rating_filter.mature {
                        return false;
                    }
                }
                _ => {
                    if !rating_filter.unrated {
                        return false;
                    }
                }
            }
        }

        if q_lower.is_empty() {
            return true;
        }
        item.title.to_lowercase().contains(q_lower)
            || item
                .workshop_id
                .as_deref()
                .is_some_and(|wid| wid.contains(q_lower))
            || item.tags.iter().any(|t| t.to_lowercase().contains(q_lower))
    }
}

pub fn filter_wallpaper_items<'a>(
    items: &'a [WallpaperItem],
    filter: &WallpaperLibraryFilter,
    rating_filter: &WallpaperRatingFilter,
) -> Vec<&'a WallpaperItem> {
    let q_lower = filter.query.trim().to_lowercase();
    items
        .iter()
        .filter(|item| filter.matches_with_lower_query(item, rating_filter, &q_lower))
        .collect()
}
