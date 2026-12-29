//! Exercise fixed camera payloads in a private fake /etc. Neither the actual
//! host kernel nor a process launcher participates in any test.

use super::{ACTOR, Target::*, Test, fs};
use niridesk_config::camera::{BLOCK, INACTIVE};

#[test]
fn first_creation_and_legacy_toggle_are_reversible_without_live_module_access() {
    let mut fx = Test::new();
    fx.install.modules = &|| panic!("must not inspect or change running modules");
    let undo = fx.save(CameraBlock, BLOCK);
    assert!(fx.install.submit(&undo, ACTOR + 1, None).is_err());
    fx.install.submit(&undo, ACTOR, None).unwrap();
    assert!(!fx.path(CameraBlock).exists());
    fx.write(CameraBlock, BLOCK);
    let undo = fx.save(CameraBlock, INACTIVE);
    fx.install.submit(&undo, ACTOR, None).unwrap();
    assert_eq!(fs::read_to_string(fx.path(CameraBlock)).unwrap(), BLOCK);
}

#[test]
fn custom_or_stale_rule_is_not_replaced_even_by_an_approved_inverse() {
    let fx = Test::new();
    let undo = fx.save(CameraBlock, BLOCK);
    let pending = fx.proposal(CameraBlock, INACTIVE);
    let custom = format!("{BLOCK}# extra rule\nblacklist foo\n");
    fx.write(CameraBlock, &custom);
    assert!(fx.install.submit(&undo, ACTOR, None).is_err());
    for request in [pending, fx.proposal(CameraBlock, INACTIVE)] {
        assert!(
            fx.install
                .submit(&request, ACTOR, Some(INACTIVE.into()))
                .is_err()
        );
    }
    assert_eq!(fs::read_to_string(fx.path(CameraBlock)).unwrap(), custom);
    assert!(
        fx.install
            .submit(&fx.proposal(CameraBlock, &custom), ACTOR, Some(custom))
            .is_err()
    );
}

#[test]
fn neither_policy_can_create_a_conflict_or_restore_one() {
    let fx = Test::new();
    let pending = fx.proposal(CameraBlock, BLOCK);
    let load = fx.save(ModulesLoad, "uvcvideo\n");
    assert!(
        fx.install
            .submit(&pending, ACTOR, Some(BLOCK.into()))
            .is_err()
    );
    fx.install.submit(&load, ACTOR, None).unwrap();
    fx.save(CameraBlock, BLOCK);
    let start = fx.proposal(ModulesLoad, "uvcvideo\n");
    assert!(
        fx.install
            .submit(&start, ACTOR, Some("uvcvideo\n".into()))
            .is_err()
    );
    let undo = fx.save(CameraBlock, INACTIVE);
    fx.save(ModulesLoad, "uvcvideo\n");
    assert!(fx.install.submit(&undo, ACTOR, None).is_err());
    assert_eq!(fs::read_to_string(fx.path(CameraBlock)).unwrap(), INACTIVE);
    fx.write(CameraBlock, "# handwritten file\n");
    fx.save(ModulesLoad, "uvcvideo\npcspkr\n");
}
