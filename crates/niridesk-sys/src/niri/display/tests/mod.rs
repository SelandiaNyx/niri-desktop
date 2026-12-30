//! Synthetic connector and file fixtures. Do not consult the real compositor
//! or $XDG_CONFIG_HOME. Hardware-specific names are deliberately test-only.
use super::document::Rules;
use super::model::*;
use super::plan::{Outputs, Plan};
use crate::niri::{NiriLogicalOutput, NiriOutput, NiriOutputMode};

mod concurrent;
mod editing;
pub(super) mod fixture;
mod graph;
mod planning;
mod recovery;
mod session;
mod storage;

fn sample() -> NiriOutput {
    NiriOutput {
        name: "out-a".into(),
        make: "Panel".into(),
        model: "Wide".into(),
        serial: None,
        modes: vec![
            NiriOutputMode {
                width: 1600,
                height: 900,
                refresh_rate: 60_000,
                is_preferred: true,
            },
            NiriOutputMode {
                width: 1280,
                height: 720,
                refresh_rate: 59_940,
                is_preferred: false,
            },
        ],
        current_mode: Some(0),
        is_custom_mode: false,
        physical_size: None,
        vrr_supported: true,
        vrr_enabled: false,
        logical: Some(NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            scale: 1.25,
            transform: "Flipped180".into(),
        }),
    }
}

fn plan(text: &str, output: NiriOutput, edit: impl FnOnce(&mut DisplayTarget)) -> Checked<Plan> {
    let outputs = Outputs::from([(output.name.clone(), output.clone())]);
    let before = Rules::parse(text)?.targets(&outputs)?;
    let mut target = *before.get(&output.name).ok_or(DisplayError::Unsupported)?;
    edit(&mut target);
    Plan::new(
        outputs,
        before,
        vec![DisplayEdit {
            observed: output,
            target,
        }],
    )
}
