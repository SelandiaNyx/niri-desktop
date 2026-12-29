//! Exercise the actual lock, receipt, publication and restoration paths on
//! temporary standard-layout trees. Never authorize an operation or reload.

use super::*;
use niridesk_config::login_power::{self, Action, Context, Key};

const T: Target = Target::LoginPower;
const ORIGINAL: &str = "# manually edited\n[Login]\nHandlePowerKey=lock\nIdleAction=ignore\n";
const PEER: &str = "etc/systemd/logind.conf.d/91-extra.conf";

fn fixture(before: Option<&str>) -> Test {
    let fx = Test::new();
    fs::create_dir_all(fx.path.join("etc/systemd")).unwrap();
    if let Some(before) = before {
        fx.write(T, before);
    }
    fx
}

fn proposal(fx: &Test, body: &str) -> Request {
    let image = fx.install.current(T).unwrap();
    let ctx = Context::inspect(
        &fx.path,
        niridesk_fs::effective_uid(),
        rustix::process::getegid().as_raw(),
        image.as_ref(),
    )
    .unwrap();
    let mut req = fx.proposal(T, body);
    req.base = ctx.version(image.as_ref());
    req
}

fn apply(fx: &Test, req: &Request, content: Option<&str>) -> io::Result<String> {
    fx.install.submit_observed(
        req,
        ACTOR,
        content.map(str::to_owned),
        &|_| panic!("unrelated daemon"),
        &fx.path,
    )
}

fn supersede(fx: &Test) {
    let path = fx.path.join(PEER);
    fs::write(&path, "[Login]\nHandlePowerKey=hibernate\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn only_an_authorized_inverse_can_restore_absence_or_a_manual_file() {
    for before in [None, Some(ORIGINAL)] {
        let fx = fixture(before);
        let desired = login_power::render(before, Key::Lid, Action::Suspend).unwrap();
        let req = proposal(&fx, &desired);
        let base = apply(&fx, &req, Some(&desired)).unwrap();
        assert_eq!(base, proposal(&fx, &desired).base);
        assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), desired);
        if let Some(text) = before {
            assert!(apply(&fx, &proposal(&fx, text), Some(text)).is_err());
        }
        let undo = Request {
            target: T,
            operation: Operation::Undo,
            base,
            desired: proof::content(T.id(), before),
            nonce: req.nonce,
        };
        apply(&fx, &undo, None).unwrap();
        assert_eq!(fs::read_to_string(fx.path(T)).ok().as_deref(), before);
        assert!(apply(&fx, &undo, None).is_err());
    }
}

#[test]
fn authorization_does_not_grant_bulk_changes_or_override_another_drop_in() {
    let fx = fixture(Some(ORIGINAL));
    let desired = ORIGINAL.replace("Key=lock", "Key=suspend");
    for text in [
        desired.replace("IdleAction=ignore", "IdleAction=poweroff"),
        desired.clone() + "HandleLidSwitch=poweroff\n",
        ORIGINAL.replace("Key=lock", "Key=factory-reset"),
        ORIGINAL.replace("Key=lock", "KeyLongPress=poweroff"),
    ] {
        assert!(apply(&fx, &proposal(&fx, &text), Some(&text)).is_err());
    }
    let old = proposal(&fx, &desired);
    supersede(&fx);
    assert!(apply(&fx, &old, Some(&desired)).is_err());
    assert!(apply(&fx, &proposal(&fx, &desired), Some(&desired)).is_err());
    assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), ORIGINAL);
}

#[test]
fn new_override_during_publication_rolls_back_only_the_managed_fragment() {
    let fx = fixture(Some(ORIGINAL));
    let desired = ORIGINAL.replace("Key=lock", "Key=suspend");
    let req = proposal(&fx, &desired);
    let hook = || {
        assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), desired);
        supersede(&fx);
    };
    let install = Install {
        etc: fx.install.etc.reopen().unwrap(),
        state: fx.install.state.reopen().unwrap(),
        modules: &available,
        after_publish: Some(&hook),
    };
    assert!(
        install
            .submit_observed(&req, ACTOR, Some(desired.clone()), &|_| panic!(), &fx.path)
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), ORIGINAL);
    assert!(fx.path.join(PEER).exists());
}
