//! Preview plans must have per-field inverse operations and refuse stale
//! device identities, mode indices, geometry and incomplete topology.
use super::*;
use crate::niri::{NiriOutputAction as Action, OutputIdentityMode};

#[test]
fn scaling_a_custom_mode_never_replaces_the_modeline() {
    let mut output = sample();
    output.is_custom_mode = true;
    let draft = plan("", output.clone(), |t| t.scale = 1.0).unwrap();
    assert_eq!(draft.steps.len(), 1);
    assert_eq!(draft.steps[0].apply, Action::Scale(1.0));
    assert_eq!(draft.steps[0].restore, Action::Scale(1.25));
    assert!(matches!(
        plan("", output, |t| t.mode_index = 1),
        Err(DisplayError::Unsupported)
    ));
    let identity = plan("", sample(), |t| t.identity = OutputIdentityMode::Connector).unwrap();
    assert!(identity.steps.is_empty());
}

#[test]
fn reject_nan_unsupported_vrr_unknown_transforms_and_invalid_indices() {
    for scale in [0.0, f64::INFINITY, f64::NAN, -2.0, 30.0] {
        assert!(plan("", sample(), |t| t.scale = scale).is_err());
    }
    assert!(plan("", sample(), |t| t.position = (i32::MAX, 0)).is_err());
    assert!(plan("", sample(), |t| t.mode_index = usize::MAX).is_err());
    assert!(plan("", sample(), |_| ()).is_err());
    let mut out = sample();
    out.vrr_supported = false;
    assert!(plan("", out.clone(), |t| t.refresh = RefreshPolicy::Always).is_err());
    out.logical.as_mut().unwrap().transform = "unknown".into();
    assert!(plan("", out.clone(), |t| t.scale = 1.5).is_err());
    out.current_mode = None;
    assert!(DisplayTarget::observed(&out).is_none());
}

#[test]
fn stale_id_and_ignored_reply_cannot_pass_readback() {
    let original = sample();
    let draft = plan("", original.clone(), |t| t.scale = 1.0).unwrap();
    let mut outputs = draft.outputs.clone();
    assert!(draft.matches(&outputs, &draft.before));
    assert!(!draft.matches(&outputs, &draft.after));
    outputs
        .get_mut("out-a")
        .unwrap()
        .logical
        .as_mut()
        .unwrap()
        .scale = 1.0;
    assert!(draft.matches(&outputs, &draft.after));
    outputs.get_mut("out-a").unwrap().serial = Some("another".into());
    assert!(!draft.topology_matches(&outputs));
    assert!(matches!(
        Plan::new(
            outputs,
            draft.before,
            vec![DisplayEdit {
                observed: original,
                target: draft.after["out-a"]
            }]
        ),
        Err(DisplayError::Changed)
    ));
}

#[test]
fn disabled_connector_and_unchanged_neighbour_are_never_sent_commands() {
    let a = sample();
    let mut b = sample();
    b.name = "out-b".into();
    b.logical.as_mut().unwrap().x = 1280;
    let mut c = sample();
    c.name = "out-c".into();
    c.current_mode = None;
    c.logical = None;
    let outputs = Outputs::from([
        (a.name.clone(), a.clone()),
        (b.name.clone(), b.clone()),
        (c.name.clone(), c),
    ]);
    let before = Rules::parse("").unwrap().targets(&outputs).unwrap();
    let mut edits = vec![
        DisplayEdit {
            target: before[&a.name],
            observed: a,
        },
        DisplayEdit {
            target: before[&b.name],
            observed: b,
        },
    ];
    edits[0].target.mode_index = 1;
    assert!(Plan::new(outputs.clone(), before.clone(), edits[..1].to_vec()).is_err());
    let draft = Plan::new(outputs, before, edits).unwrap();
    assert_eq!(draft.steps.len(), 1);
    assert_eq!(draft.steps[0].name, "out-a");
    assert_eq!(
        draft.steps[0].apply,
        Action::Mode {
            width: 1280,
            height: 720,
            refresh: Some(59.94)
        }
    );
}

#[test]
fn on_demand_policy_is_separate_from_instantaneous_vrr() {
    let kdl = "output \"out-a\" { variable-refresh-rate on-demand=true; }\n";
    let draft = plan(kdl, sample(), |t| t.scale = 1.0).unwrap();
    assert_eq!(draft.before["out-a"].refresh, RefreshPolicy::OnDemand);
    assert_eq!(draft.steps.len(), 1);
    let mut active = draft.outputs.clone();
    active.get_mut("out-a").unwrap().vrr_enabled = true;
    assert!(draft.matches(&active, &draft.before));
}
