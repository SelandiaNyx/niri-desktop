//! Interpret the power_supply ABI conservatively. Custom mode permits user
//! thresholds. Standard, Long Life and the other profiles must not be
//! silently switched by the charge-limit card. Drivers may expose neither
//! type file. If both exist their selected modes must agree.

use super::super::Mode;
use std::collections::BTreeSet;

const TYPES: [&str; 9] = [
    "Unknown",
    "N/A",
    "Trickle",
    "Fast",
    "Standard",
    "Adaptive",
    "Custom",
    "Long_Life",
    "Bypass",
];
const BEHAVIOURS: [&str; 4] = [
    "auto",
    "inhibit-charge",
    "inhibit-charge-awake",
    "force-discharge",
];

fn selected<'a>(list: &'a str, choices: &[&str]) -> Option<&'a str> {
    let mut active = None;
    let mut seen = BTreeSet::new();
    for token in list.split_ascii_whitespace() {
        let choice = if let Some(marked) = token.strip_prefix('[').and_then(|v| v.strip_suffix(']'))
        {
            if active.replace(marked).is_some() {
                return None;
            }
            marked
        } else {
            token
        };
        if !choices.contains(&choice) || !seen.insert(choice) {
            return None;
        }
    }
    active
}

pub(super) fn inspect(kind: Option<&str>, types: Option<&str>, behaviour: Option<&str>) -> Mode {
    let kind = match kind {
        Some("Long Life") => Some("Long_Life"),
        Some(t) if TYPES.contains(&t) => Some(t),
        Some(_) => return Mode::Unknown,
        None => None,
    };
    let current = match types {
        Some(list) => match selected(list, &TYPES) {
            Some(now) if kind.is_none_or(|v| v == now) => Some(now),
            _ => return Mode::Unknown,
        },
        None => kind,
    };
    if let Some(list) = behaviour {
        match selected(list, &BEHAVIOURS) {
            Some("auto") => {}
            Some(_) => return Mode::Other,
            None => return Mode::Unknown,
        }
    }
    match current {
        None => Mode::Unreported,
        Some("Unknown" | "N/A") => Mode::Unknown,
        Some("Custom") => Mode::Custom,
        Some(_) => Mode::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_is_explicit_and_other_modes_are_never_changed() {
        assert_eq!(inspect(None, None, None), Mode::Unreported);
        for (kind, types) in [
            (Some("Custom"), None),
            (None, Some("Standard [Custom] Long_Life")),
            (Some("Custom"), Some("Standard [Custom]")),
        ] {
            assert_eq!(
                inspect(kind, types, Some("[auto] inhibit-charge")),
                Mode::Custom
            );
            assert_eq!(
                inspect(kind, types, Some("auto [force-discharge]")),
                Mode::Other
            );
        }
        for (kind, types) in [
            ("Standard", "[Standard] Custom"),
            ("Long Life", "Custom [Long_Life]"),
            ("Adaptive", "[Adaptive]"),
            ("Fast", "[Fast]"),
            ("Bypass", "[Bypass]"),
        ] {
            assert_eq!(inspect(Some(kind), Some(types), None), Mode::Other);
        }
        for raw in [
            "",
            "Custom",
            "[Custom] [Fast]",
            "Custom [Custom]",
            "[unknown]",
            "[Standard] Custom",
        ] {
            assert_eq!(
                inspect(Some("Custom"), Some(raw), None),
                Mode::Unknown,
                "{raw}"
            );
        }
        assert_eq!(inspect(None, None, Some("auto")), Mode::Unknown);
        assert_eq!(inspect(Some("Unknown"), None, None), Mode::Unknown);
    }
}
