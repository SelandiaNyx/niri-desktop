//! Closed scene definitions. No user-supplied target values or slugs are
//! executed. Disabled night light retains its temperature. A requested
//! presentation lock must never displace a manual stay-awake request.

use niridesk_ipc::{
    PerfMode, PerformanceSettings, PowerProfile, SceneAwake, SceneNight, ScenePower, SceneProfile,
    SceneSettings,
};

pub(super) fn target(profile: SceneProfile, before: SceneSettings, offline: bool) -> SceneSettings {
    use SceneProfile::*;
    let mode = match profile {
        Focus | Presentation => PerfMode::Balanced,
        Gaming => PerfMode::Gaming,
        Eco => PerfMode::Eco,
    };
    let warm = matches!(profile, Focus | Eco);
    let awake = matches!(profile, Gaming | Presentation);
    SceneSettings {
        quiet: (profile != Eco).then_some(true),
        rail: (profile != Eco).then_some(profile != Gaming),
        telemetry: matches!(profile, Focus | Presentation).then_some(false),
        night: Some(SceneNight {
            enabled: warm,
            kelvin: if warm {
                4200
            } else {
                before.night.map_or(4200, |n| n.kelvin)
            },
        }),
        awake: Some(if awake {
            SceneAwake::Scene
        } else {
            SceneAwake::Available
        }),
        power: Some(ScenePower {
            saved: PerformanceSettings {
                mode,
                auto_enabled: false,
            },
            profile: (!offline).then(|| PowerProfile::for_mode(mode)),
        }),
    }
}
