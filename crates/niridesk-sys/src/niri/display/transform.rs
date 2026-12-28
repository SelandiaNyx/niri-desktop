//! Niri uses different spellings for KDL and Serde. In particular a wire
//! "Flipped180" is KDL "flipped-180". Never lower-case a JSON variant to guess
//! the KDL name. Unknown values disable editing instead of resetting rotation.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputTransform {
    Normal,
    #[serde(rename = "90")]
    Rotate90,
    #[serde(rename = "180")]
    Rotate180,
    #[serde(rename = "270")]
    Rotate270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl OutputTransform {
    pub const ALL: [Self; 8] = [
        Self::Normal,
        Self::Rotate90,
        Self::Rotate180,
        Self::Rotate270,
        Self::Flipped,
        Self::Flipped90,
        Self::Flipped180,
        Self::Flipped270,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "normal" | "Normal" => Self::Normal,
            "90" => Self::Rotate90,
            "180" => Self::Rotate180,
            "270" => Self::Rotate270,
            "flipped" | "Flipped" => Self::Flipped,
            "flipped-90" | "Flipped90" => Self::Flipped90,
            "flipped-180" | "Flipped180" => Self::Flipped180,
            "flipped-270" | "Flipped270" => Self::Flipped270,
            _ => return None,
        })
    }

    pub const fn kdl(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Rotate90 => "90",
            Self::Rotate180 => "180",
            Self::Rotate270 => "270",
            Self::Flipped => "flipped",
            Self::Flipped90 => "flipped-90",
            Self::Flipped180 => "flipped-180",
            Self::Flipped270 => "flipped-270",
        }
    }

    pub const fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::Rotate90 | Self::Rotate270 | Self::Flipped90 | Self::Flipped270
        )
    }
}

#[cfg(test)]
mod tests {
    use super::OutputTransform;

    #[test]
    fn every_transform_round_trips_through_both_dialects() {
        for (index, t) in OutputTransform::ALL.into_iter().enumerate() {
            let wire = serde_json::to_value(t).unwrap();
            assert_eq!(OutputTransform::parse(wire.as_str().unwrap()), Some(t));
            assert_eq!(OutputTransform::parse(t.kdl()), Some(t));
            assert_eq!(t.swaps_axes(), index % 2 != 0);
        }
    }
}
