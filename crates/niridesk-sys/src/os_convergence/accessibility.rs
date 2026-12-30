//! Accessibility presets are drafts. Each destination is inspected and
//! confirmed separately. Legacy accessibility.json snapshots have no proof
//! of ownership or user-value provenance and cannot safely be restored.

use serde::{Deserialize, Serialize};

/// Quick accessibility presets spanning standard, comfort, high-contrast large, and motion-safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessibilityPreset {
    Standard,
    VisionComfort,
    HighContrastLarge,
    MotionSafe,
}

impl AccessibilityPreset {
    pub const ALL: [Self; 4] = [
        Self::Standard,
        Self::VisionComfort,
        Self::HighContrastLarge,
        Self::MotionSafe,
    ];

    pub const fn to_state(self) -> AccessibilityState {
        match self {
            Self::Standard => AccessibilityState {
                high_contrast: false,
                cursor_size: 24,
                reduced_motion: false,
                text_scale_percent: 100,
            },
            Self::VisionComfort => AccessibilityState {
                high_contrast: false,
                cursor_size: 32,
                reduced_motion: false,
                text_scale_percent: 115,
            },
            Self::HighContrastLarge => AccessibilityState {
                high_contrast: true,
                cursor_size: 48,
                reduced_motion: true,
                text_scale_percent: 125,
            },
            Self::MotionSafe => AccessibilityState {
                high_contrast: false,
                cursor_size: 24,
                reduced_motion: true,
                text_scale_percent: 100,
            },
        }
    }
}

/// Editable suggestions, never a claim about the current desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibilityState {
    pub high_contrast: bool,
    pub cursor_size: u32,
    pub reduced_motion: bool,
    pub text_scale_percent: u16,
}

impl Default for AccessibilityState {
    fn default() -> Self {
        AccessibilityPreset::Standard.to_state()
    }
}

impl AccessibilityState {
    /// Normalize cursor size (`24 | 32 | 48`) and text scale (`100..=135`).
    pub fn sanitized(&self) -> Self {
        let cursor_size = match self.cursor_size {
            0..=28 => 24,
            29..=40 => 32,
            _ => 48,
        };
        let text_scale_percent = self.text_scale_percent.clamp(100, 135);
        Self {
            high_contrast: self.high_contrast,
            cursor_size,
            reduced_motion: self.reduced_motion,
            text_scale_percent,
        }
    }

    /// Return the matching preset if all fields match one of the four canonical profiles.
    pub fn matching_preset(&self) -> Option<AccessibilityPreset> {
        let s = self;
        AccessibilityPreset::ALL.into_iter().find(|p| {
            let t = p.to_state();
            t.high_contrast == s.high_contrast
                && t.cursor_size == s.cursor_size
                && t.reduced_motion == s.reduced_motion
                && t.text_scale_percent == s.text_scale_percent
        })
    }
}
