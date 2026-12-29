//! Reviewed desktop scenes. A commit carries only the ticket from the last
//! preview. The caller cannot supply a target value, file path, socket or
//! list of commands. The older DesktopMode request opens a review only.

use super::{PerformanceSettings, PowerProfile};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneProfile {
    Focus,
    Gaming,
    Presentation,
    Eco,
}

impl SceneProfile {
    /// Canonical display order on Studio's Home dashboard.
    pub const ALL: [Self; 4] = [Self::Focus, Self::Gaming, Self::Presentation, Self::Eco];

    /// Machine-readable slug used in JSON snapshots and logs.
    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Gaming => "gaming",
            Self::Presentation => "presentation",
            Self::Eco => "eco",
        }
    }

    /// Case-insensitive slug parser returning `None` for unrecognized values.
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "focus" | "work" | "study" => Some(Self::Focus),
            "gaming" | "game" => Some(Self::Gaming),
            "presentation" | "present" | "meeting" => Some(Self::Presentation),
            "eco" | "saver" | "battery" => Some(Self::Eco),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SceneGoal {
    Apply(SceneProfile),
    Undo,
    Keep,
}

impl SceneGoal {
    pub fn from_slug(slug: &str) -> Option<Self> {
        if slug.len() > 24 || !slug.is_ascii() || slug.chars().any(char::is_control) {
            return None;
        }
        match slug.trim().to_ascii_lowercase().as_str() {
            "restore" | "undo" => Some(Self::Undo),
            other => SceneProfile::from_slug(other).map(Self::Apply),
        }
    }

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Apply(profile) => profile.as_slug(),
            Self::Undo => "undo",
            Self::Keep => "keep",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SceneAction {
    /// None resolves a requested Studio deep link, otherwise reports status.
    Inspect(Option<SceneGoal>),
    Confirm {
        revision: [u8; 32],
    },
    /// Navigation only. An older peer must never receive a mutating fallback.
    Open(SceneGoal),
    /// Home quick tile. Compare the displayed state on the UI owner before switching.
    Quiet {
        before: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScenePart {
    Quiet,
    Rail,
    Telemetry,
    Night,
    Awake,
    Performance,
}

impl ScenePart {
    pub const ALL: [Self; 6] = [
        Self::Quiet,
        Self::Rail,
        Self::Telemetry,
        Self::Night,
        Self::Awake,
        Self::Performance,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneParts([bool; 6]);

impl SceneParts {
    pub fn contains(self, field: ScenePart) -> bool {
        self.0[field as usize]
    }
    pub fn set(&mut self, field: ScenePart, value: bool) {
        self.0[field as usize] = value;
    }
    pub fn is_empty(self) -> bool {
        self.0 == [false; 6]
    }
    pub fn iter(self) -> impl Iterator<Item = ScenePart> {
        ScenePart::ALL
            .into_iter()
            .filter(move |&p| self.contains(p))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SceneAwake {
    Available,
    Manual,
    Scene,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneNight {
    pub enabled: bool,
    pub kelvin: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenePower {
    pub saved: PerformanceSettings,
    /// Absent in the offline preferences-only workflow.
    pub profile: Option<PowerProfile>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSettings {
    pub quiet: Option<bool>,
    pub rail: Option<bool>,
    pub telemetry: Option<bool>,
    pub night: Option<SceneNight>,
    pub awake: Option<SceneAwake>,
    pub power: Option<ScenePower>,
}

impl SceneSettings {
    pub fn known(self, part: ScenePart) -> bool {
        !self.agrees(Self::default(), part)
    }

    pub fn agrees(self, other: Self, part: ScenePart) -> bool {
        match part {
            ScenePart::Quiet => self.quiet == other.quiet,
            ScenePart::Rail => self.rail == other.rail,
            ScenePart::Telemetry => self.telemetry == other.telemetry,
            ScenePart::Night => self.night == other.night,
            ScenePart::Awake => self.awake == other.awake,
            ScenePart::Performance => self.power == other.power,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SceneStage {
    #[default]
    Status,
    Ready,
    NoChange,
    RestoreFirst,
    Completed,
    Incomplete,
    Changed,
    Unavailable,
}

/// Everything the user needs for an explicit review. A missing observation
/// is never a default or consent to switch it. A partial receipt keeps
/// outstanding work visible after a page rebuild or daemon restart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneReview {
    pub revision: [u8; 32],
    pub stage: SceneStage,
    pub goal: Option<SceneGoal>,
    pub active: Option<SceneProfile>,
    pub offline: bool,
    pub legacy: bool,
    pub before: SceneSettings,
    pub target: SceneSettings,
    pub changes: SceneParts,
    pub skipped: SceneParts,
    pub confirmed: SceneParts,
    pub outstanding: SceneParts,
}
