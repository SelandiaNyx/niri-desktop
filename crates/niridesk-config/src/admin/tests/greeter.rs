//! Exercise the privileged protocol in ordinary private directories. A
//! mismatched receipt, actor or public file must remain a hard refusal.

use super::{ACTOR, Test, fs, symlink};
use crate::greeter::publish;
use niridesk_config::{
    greeter::{self, Bitmap, Request, Size},
    proof::{self, Operation},
};
use std::{
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
};

fn image(seed: u8) -> Bitmap {
    Bitmap::from_pixels(Size::new(2, 1).unwrap(), &[seed; 6], 3, 6).unwrap()
}

fn group() -> u32 {
    rustix::process::getegid().as_raw()
}

fn request(t: &Test, seed: u8) -> Request {
    Request {
        operation: Operation::Save,
        base: greeter::version(
            greeter::read_public(&t.install.etc, group())
                .unwrap()
                .as_ref(),
        ),
        desired: greeter::content(Some(&image(seed))),
        nonce: proof::new_nonce().unwrap(),
    }
}

fn apply(t: &Test, req: &Request, actor: u32, data: Option<u8>) -> io::Result<String> {
    publish(
        &t.install.etc,
        &t.install.state,
        group(),
        req,
        actor,
        data.map(image),
    )
}

#[test]
fn creates_updates_then_allows_one_exact_restore_and_another_save() {
    let t = Test::new();
    let path = t.path.join(greeter::PATH.trim_start_matches('/'));
    let create = request(&t, 1);
    let first = apply(&t, &create, ACTOR, Some(1)).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o644);
    assert_eq!(fs::read(&path).unwrap(), image(1).bytes());
    assert!(apply(&t, &create, ACTOR, Some(1)).is_err());
    let replace = request(&t, 2);
    assert_eq!(replace.base, first);
    assert!(apply(&t, &replace, ACTOR + 1, Some(2)).is_err());
    assert!(apply(&t, &replace, ACTOR, Some(3)).is_err());
    let second = apply(&t, &replace, ACTOR, Some(2)).unwrap();
    let undo = Request {
        operation: Operation::Undo,
        base: second,
        nonce: replace.nonce,
        desired: greeter::content(Some(&image(1))),
    };
    let mut forged = undo.clone();
    forged.nonce = create.nonce;
    assert!(apply(&t, &forged, ACTOR, None).is_err());
    assert!(apply(&t, &undo, ACTOR + 1, None).is_err());
    assert!(apply(&t, &undo, ACTOR, Some(1)).is_err());
    assert_eq!(fs::read(&path).unwrap(), image(2).bytes());
    apply(&t, &undo, ACTOR, None).unwrap();
    assert_eq!(fs::read(&path).unwrap(), image(1).bytes());
    assert!(apply(&t, &undo, ACTOR, None).is_err());
    apply(&t, &request(&t, 4), ACTOR, Some(4)).unwrap();
    let state = t.path.join("history").join(greeter::VERSION);
    for name in ["latest.bin", "prepared.bin"] {
        assert_eq!(
            fs::metadata(state.join(name)).unwrap().mode() & 0o7777,
            0o600
        );
    }
}

#[test]
fn undo_first_creation_removes_only_the_managed_file() {
    let t = Test::new();
    let req = request(&t, 0);
    let base = apply(&t, &req, ACTOR, Some(0)).unwrap();
    let dir = t.path.join("etc").join(greeter::DIR);
    fs::write(dir.join("wallpaper.png"), b"custom").unwrap();
    let undo = Request {
        operation: Operation::Undo,
        base,
        nonce: req.nonce,
        desired: greeter::content(None),
    };
    assert_eq!(
        apply(&t, &undo, ACTOR, None).unwrap(),
        greeter::version(None)
    );
    assert!(!dir.join(greeter::NAME).exists());
    assert_eq!(fs::read(dir.join("wallpaper.png")).unwrap(), b"custom");
}

#[test]
fn a_matching_format_is_not_authority_and_replaced_inodes_are_protected() {
    let t = Test::new();
    let dir = t.path.join("etc").join(greeter::DIR);
    fs::create_dir(&dir).unwrap();
    let target = dir.join(greeter::NAME);
    fs::write(&target, image(1).bytes()).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(apply(&t, &request(&t, 3), ACTOR, Some(3)).is_err());
    fs::remove_file(&target).unwrap();
    apply(&t, &request(&t, 1), ACTOR, Some(1)).unwrap();
    let req = request(&t, 2);
    fs::rename(&target, dir.join("other")).unwrap();
    fs::copy(dir.join("other"), &target).unwrap();
    assert!(apply(&t, &req, ACTOR, Some(2)).is_err());
    assert!(apply(&t, &request(&t, 2), ACTOR, Some(2)).is_err());
    fs::remove_file(&target).unwrap();
    symlink(dir.join("other"), &target).unwrap();
    assert!(greeter::read_public(&t.install.etc, group()).is_err());
    fs::remove_file(&target).unwrap();
    fs::hard_link(dir.join("other"), &target).unwrap();
    assert!(greeter::read_public(&t.install.etc, group()).is_err());
    assert_eq!(fs::read(target).unwrap(), image(1).bytes());
}
