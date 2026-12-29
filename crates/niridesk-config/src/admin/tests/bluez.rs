//! Fixed temporary root and synthetic daemon evidence. Exercise the real
//! journal, checked exchange and post-publication rollback without loading
//! a service, changing /etc or invoking any privileged process.

use super::*;
use niridesk_config::bluez::{Service, render};
use niridesk_fs::transaction::Stamp;
use std::cell::Cell;

const TARGET: Target = Target::BluezExperimental;
const TEMPLATE: &str =
    "[General]\n#Experimental = false\nKernelExperimental = false\n[LE]\nOther = 5\n";
const ENABLED: &str =
    "[General]\nExperimental = true\nKernelExperimental = false\n[LE]\nOther = 5\n";

fn simulated(_: &Stamp) -> io::Result<Service> {
    Ok(Service {
        pid: None,
        command: "/usr/lib/bluetooth/bluetoothd",
        installation: "fixture".into(),
    })
}

fn proposal(fx: &Test, body: &str) -> Request {
    let image = fx.install.current(TARGET).unwrap().unwrap();
    let service = simulated(&image.stamp).unwrap();
    Request {
        target: TARGET,
        operation: Operation::Save,
        base: service.version(&image),
        desired: proof::content(TARGET.id(), Some(body)),
        nonce: proof::new_nonce().unwrap(),
    }
}

#[test]
fn only_verified_undo_can_restore_the_exact_template() {
    let fx = Test::new();
    assert!(fx.install.current(TARGET).is_err());
    assert!(!fx.path(TARGET).parent().unwrap().exists());
    fx.write(TARGET, TEMPLATE);
    assert_eq!(render(TEMPLATE).unwrap(), ENABLED);
    for body in [
        ENABLED.replace("Other = 5", "Other = 6"),
        ENABLED.replace("KernelExperimental = false", "KernelExperimental = true"),
        format!("{ENABLED}Experimental = false\n"),
        ENABLED.replace("Experimental = true", "Experimental = false"),
    ] {
        let req = proposal(&fx, &body);
        assert!(
            fx.install
                .submit_checked(&req, ACTOR, Some(body), &simulated)
                .is_err()
        );
    }
    let save = proposal(&fx, ENABLED);
    let base = fx
        .install
        .submit_checked(&save, ACTOR, Some(ENABLED.into()), &simulated)
        .unwrap();
    assert_eq!(base, proposal(&fx, TEMPLATE).base);
    assert!(
        fx.install
            .submit_checked(
                &proposal(&fx, TEMPLATE),
                ACTOR,
                Some(TEMPLATE.into()),
                &simulated
            )
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), ENABLED);
    let undo = Request {
        target: TARGET,
        operation: Operation::Undo,
        nonce: save.nonce,
        base,
        desired: proof::content(TARGET.id(), Some(TEMPLATE)),
    };
    assert!(
        fx.install
            .submit_checked(&undo, ACTOR + 1, None, &simulated)
            .is_err()
    );
    fx.install
        .submit_checked(&undo, ACTOR, None, &simulated)
        .unwrap();
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), TEMPLATE);
    assert!(
        fx.install
            .submit_checked(&undo, ACTOR, None, &simulated)
            .is_err()
    );
}

#[test]
fn installation_or_runtime_change_rejects_and_rolls_back() {
    for fail_at in 1..=3 {
        let fx = Test::new();
        fx.write(TARGET, TEMPLATE);
        let req = proposal(&fx, ENABLED);
        let count = Cell::new(0);
        let observe = |stamp: &Stamp| {
            let mut service = simulated(stamp)?;
            count.set(count.get() + 1);
            if count.get() == fail_at {
                if fail_at == 1 {
                    service.installation = "different installation".into()
                } else {
                    service.pid = Some(345)
                }
                if fail_at == 3 {
                    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), ENABLED);
                }
            }
            Ok(service)
        };
        let err = fx
            .install
            .submit_checked(&req, ACTOR, Some(ENABLED.into()), &observe)
            .unwrap_err();
        assert_eq!(count.get(), fail_at);
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), TEMPLATE);
    }
}

#[test]
fn replaced_or_private_configuration_is_never_rewritten() {
    let fx = Test::new();
    fx.write(TARGET, TEMPLATE);
    let req = proposal(&fx, ENABLED);
    let file = fx.path(TARGET);
    for content in [
        format!("{TEMPLATE}#Passkey=hidden\n"),
        format!("{TEMPLATE}Extra=true\n"),
    ] {
        fx.write(TARGET, &content);
        assert!(
            fx.install
                .submit_checked(&req, ACTOR, Some(ENABLED.into()), &simulated)
                .is_err()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), content);
    }
    fs::remove_file(&file).unwrap();
    assert!(
        fx.install
            .submit_checked(&req, ACTOR, Some(ENABLED.into()), &simulated)
            .is_err()
    );
    assert!(!file.exists());
}
