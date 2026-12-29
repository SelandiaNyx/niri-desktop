//! Wire numbers are append-only. Profiles and receipts are bounded values.
//! Compatibility probes only encode data in memory and never contact Shell.
use crate::*;

#[test]
fn scene_receipts_append_without_reusing_the_performance_reply() {
    let mut changes = SceneParts::default();
    changes.set(ScenePart::Quiet, true);
    changes.set(ScenePart::Awake, true);
    let review = SceneReview {
        revision: [13; 32],
        stage: SceneStage::Ready,
        goal: Some(SceneGoal::Apply(SceneProfile::Focus)),
        changes,
        ..Default::default()
    };
    let reply = DaemonResponse::SceneReview(review);
    for codec in [WireCodec::Bincode, WireCodec::Json] {
        let bytes = encode_frame_to_vec(codec, &reply).unwrap();
        assert_eq!(
            decode_frame_from_slice::<DaemonResponse>(&bytes).unwrap().0,
            reply
        );
    }
    assert_eq!(
        &encode_frame_to_vec(WireCodec::Bincode, &reply).unwrap()[8..12],
        &[12, 0, 0, 0]
    );
    assert_eq!(
        changes.iter().collect::<Vec<_>>(),
        vec![ScenePart::Quiet, ScenePart::Awake]
    );
}

#[test]
fn known_route_aliases_never_accept_arbitrary_confirmation_text() {
    assert_eq!(
        SceneGoal::from_slug("work"),
        Some(SceneGoal::Apply(SceneProfile::Focus))
    );
    assert_eq!(SceneGoal::from_slug("restore"), Some(SceneGoal::Undo));
    for invalid in [
        "",
        "keep",
        "yes",
        "game\n",
        "focus\u{202e}",
        "eco;undo",
        "x",
    ] {
        assert_eq!(SceneGoal::from_slug(invalid), None);
    }
}
