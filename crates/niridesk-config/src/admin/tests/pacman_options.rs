//! Synthetic /etc only. Validate the same administrator decisions used on
//! save and on undo without invoking a package utility or the system bus.

use super::*;

const DIRECT: &str = "[options]\nArchitecture = auto\n# local\n[extra]\nServer = https://direct.example/$repo/os/$arch\n";
const OPTIONS: Target = Target::PacmanOptions;

fn edited(before: &str) -> String {
    before.replace("[options]\n", "[options]\nColor\nParallelDownloads = 6\n")
}

#[test]
fn direct_configuration_does_not_inspect_an_unreferenced_list() {
    let fx = Test::new();
    fx.write(OPTIONS, DIRECT);
    let mirror = fx.path(Target::Mirrorlist);
    fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    symlink(fx.path(OPTIONS), &mirror).unwrap();
    let undo = fx.save(OPTIONS, &edited(DIRECT));
    fx.install.submit(&undo, ACTOR, None).unwrap();
    assert_eq!(fs::read_to_string(fx.path(OPTIONS)).unwrap(), DIRECT);
    assert!(mirror.is_symlink());
}

#[test]
fn actually_included_list_is_versioned_for_save_and_undo() {
    let fx = mirror_fixture();
    let body = edited(PACMAN);
    let previous = fx.proposal(OPTIONS, &body);
    let mirror = fx.path(Target::Mirrorlist);
    let same = fx.path.join("same");
    fs::copy(&mirror, &same).unwrap();
    fs::rename(&same, &mirror).unwrap();
    assert!(
        fx.install
            .submit(&previous, ACTOR, Some(body.clone()))
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.path(OPTIONS)).unwrap(), PACMAN);
    let undo = fx.save(OPTIONS, &body);
    fx.install.submit(&undo, ACTOR, None).unwrap();
    assert_eq!(fs::read_to_string(fx.path(OPTIONS)).unwrap(), PACMAN);
    let undo = fx.save(OPTIONS, &body);
    fx.write(Target::Mirrorlist, &MIRRORS.replace("one", "new"));
    assert!(fx.install.submit(&undo, ACTOR, None).is_err());
    assert_eq!(fs::read_to_string(fx.path(OPTIONS)).unwrap(), body);
}

#[test]
fn never_install_when_an_include_became_opaque() {
    for case in 0..7 {
        let fx = mirror_fixture();
        let body = edited(PACMAN);
        let req = fx.proposal(OPTIONS, &body);
        let mirror = fx.path(Target::Mirrorlist);
        match case {
            0 => fs::remove_file(&mirror).unwrap(),
            1 => {
                fs::remove_file(&mirror).unwrap();
                symlink(fx.path(OPTIONS), &mirror).unwrap();
            }
            2 => fs::hard_link(&mirror, fx.path.join("alias")).unwrap(),
            3 => fs::set_permissions(&mirror, fs::Permissions::from_mode(0o600)).unwrap(),
            4 => fx.write(Target::Mirrorlist, "[options]\nParallelDownloads = 9\n"),
            5 => fx.write(Target::Mirrorlist, "Include = /etc/secret\n"),
            _ => fx.write(Target::Mirrorlist, &format!("#{MIRRORS}")),
        }
        assert!(fx.install.submit(&req, ACTOR, Some(body)).is_err());
        assert_eq!(fs::read_to_string(fx.path(OPTIONS)).unwrap(), PACMAN);
    }
}

#[test]
fn malformed_save_payloads_are_rejected_independently_of_the_client() {
    let fx = mirror_fixture();
    let body = edited(PACMAN);
    for bad in [
        body.replace("core", "extra"),
        body.replace("Architecture = auto", "SigLevel = Never"),
        body.replace("ParallelDownloads = 6", "ParallelDownloads = 100"),
        body.replace("Color", "Color\nHookDir = /tmp/fake"),
        body.replace("Color", "Color\nXferCommand = anything"),
        body.replace("Color", "Color\n# text"),
    ] {
        let req = fx.proposal(OPTIONS, &bad);
        assert!(fx.install.submit(&req, ACTOR, Some(bad)).is_err());
        assert_eq!(fs::read_to_string(fx.path(OPTIONS)).unwrap(), PACMAN);
    }
}

#[test]
fn a_peer_change_in_the_publication_window_rolls_back_both_directions() {
    for (target, desired, peer, external) in [
        (
            OPTIONS,
            edited(PACMAN),
            Target::Mirrorlist,
            MIRRORS.replace("one", "new"),
        ),
        (
            Target::Mirrorlist,
            MIRRORS.replace("# ", " "),
            OPTIONS,
            PACMAN.replace("core", "other"),
        ),
    ] {
        let fx = mirror_fixture();
        let original = fs::read_to_string(fx.path(target)).unwrap();
        let request = fx.proposal(target, &desired);
        let observed = std::cell::Cell::new(false);
        let hook = || {
            assert_eq!(fs::read_to_string(fx.path(target)).unwrap(), desired);
            fx.write(peer, &external);
            observed.set(true);
        };
        let install = Install {
            etc: fx.install.etc.reopen().unwrap(),
            state: fx.install.state.reopen().unwrap(),
            modules: &available,
            after_publish: Some(&hook),
        };
        let err = install
            .submit(&request, ACTOR, Some(desired.clone()))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(observed.get());
        assert_eq!(fs::read_to_string(fx.path(target)).unwrap(), original);
        assert_eq!(fs::read_to_string(fx.path(peer)).unwrap(), external);
        assert!(
            !fx.path
                .join("history")
                .join(target.id())
                .join("latest.json")
                .exists()
        );
    }
}

#[test]
fn package_domain_lock_serializes_the_two_files_only() {
    let fx = mirror_fixture();
    let domain = fx
        .install
        .state
        .child("pacman".as_ref(), true, true)
        .unwrap();
    let lock = domain.lock().unwrap();
    for (target, desired) in [
        (OPTIONS, edited(PACMAN)),
        (Target::Mirrorlist, MIRRORS.replace("# ", " ")),
    ] {
        let request = fx.proposal(target, &desired);
        let err = fx
            .install
            .submit(&request, ACTOR, Some(desired))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }
    let undo = fx.save(Target::VirtualMemory, VM);
    fx.install.submit(&undo, ACTOR, None).unwrap();
    drop(lock);
    fx.save(OPTIONS, &edited(PACMAN));
}

#[test]
fn every_package_target_requires_an_existing_guarded_primary() {
    let fx = Test::new();
    for &target in niridesk_config::SYSTEM_TARGETS {
        let result = niridesk_config::pacman::PackageSource::inspect(
            target,
            &fx.install.etc,
            rustix::process::getegid().as_raw(),
            None,
        );
        assert_eq!(result.is_some(), target.is_package());
        if let Some(source) = result {
            assert!(source.is_err())
        }
    }
}
