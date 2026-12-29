//! Exercise the real authorization boundary against synthetic kbd data.
//! A spoofed request, vanished resource or changed file must never overwrite
//! a manual setting or advance the last validated undo record.

use super::*;
use niridesk_config::regional::Context;
const T: Target = Target::Console;
const ORIGINAL: &str = "# console\r\nKEYMAP='us'\r\nFONT=local\r\nXKBLAYOUT=fr";
const DESIRED: &str = "# console\r\nKEYMAP='de'\r\nFONT=local\r\nXKBLAYOUT=fr";

fn asset(fx: &Test, name: &str) -> PathBuf {
    let file = fx.path.join("usr/share/kbd/keymaps/pc").join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"mock").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    file
}

fn fixture(before: Option<&str>) -> Test {
    let fx = Test::new();
    if let Some(text) = before {
        fx.write(T, text);
    }
    asset(&fx, "us.map");
    asset(&fx, "de.map.gz");
    fx
}
fn request(fx: &Test, body: &str) -> Request {
    let ctx = Context::observe(
        &fx.path,
        niridesk_fs::effective_uid(),
        rustix::process::getegid().as_raw(),
        T,
    )
    .unwrap();
    let image = fx.install.current(T).unwrap();
    Request {
        base: ctx.version(image.as_ref()),
        ..fx.proposal(T, body)
    }
}
fn run(fx: &Test, req: &Request, actor: u32, text: Option<&str>) -> io::Result<String> {
    fx.install
        .submit_observed(req, actor, text.map(str::to_owned), &|_| panic!(), &fx.path)
}

#[test]
fn only_authorized_actor_can_recover_original_bytes_or_absence() {
    for (before, after) in [(None, "KEYMAP=us\n"), (Some(ORIGINAL), DESIRED)] {
        let fx = fixture(before);
        let req = request(&fx, after);
        let base = run(&fx, &req, ACTOR, Some(after)).unwrap();
        assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), after);
        assert_eq!(base, request(&fx, after).base);
        let back = Request {
            target: T,
            operation: Operation::Undo,
            base,
            nonce: req.nonce,
            desired: proof::content(T.id(), before),
        };
        assert!(run(&fx, &back, ACTOR + 1, None).is_err());
        assert!(run(&fx, &back, ACTOR, Some("KEYMAP=other")).is_err());
        run(&fx, &back, ACTOR, None).unwrap();
        assert_eq!(fs::read_to_string(fx.path(T)).ok().as_deref(), before);
        assert!(run(&fx, &back, ACTOR, None).is_err());
    }
}

#[test]
fn arbitrary_content_and_resource_switch_during_authorization_are_rejected() {
    let fx = fixture(Some(ORIGINAL));
    for body in [
        DESIRED.replace("de", "absent"),
        DESIRED.replace("local", "other"),
        DESIRED.replace("fr", "uk"),
        DESIRED.replace("de", "-c"),
        DESIRED.replace("de", "/tmp/user"),
        DESIRED.replace("# console", "# forged"),
    ] {
        assert!(run(&fx, &request(&fx, &body), ACTOR, Some(&body)).is_err());
    }
    let old = request(&fx, DESIRED);
    let file = fx.path.join("usr/share/kbd/keymaps/pc/de.map.gz");
    fs::rename(&file, fx.path.join("kept")).unwrap();
    asset(&fx, "de.map.gz");
    assert!(run(&fx, &old, ACTOR, Some(DESIRED)).is_err());
    assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), ORIGINAL);
    let current = request(&fx, DESIRED);
    fs::rename(fx.path(T), fx.path.join("saved")).unwrap();
    fx.write(T, ORIGINAL);
    assert!(run(&fx, &current, ACTOR, Some(DESIRED)).is_err());
}

#[test]
fn asset_disappearance_after_exchange_restores_the_file() {
    let fx = fixture(Some(ORIGINAL));
    let req = request(&fx, DESIRED);
    let hook = || {
        assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), DESIRED);
        fs::remove_file(fx.path.join("usr/share/kbd/keymaps/pc/de.map.gz")).unwrap();
    };
    let install = Install {
        etc: fx.install.etc.reopen().unwrap(),
        state: fx.install.state.reopen().unwrap(),
        modules: &available,
        after_publish: Some(&hook),
    };
    assert!(
        install
            .submit_observed(&req, ACTOR, Some(DESIRED.into()), &|_| panic!(), &fx.path)
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.path(T)).unwrap(), ORIGINAL);
}

#[test]
fn private_or_redirected_files_are_not_read_as_public_documents() {
    let fx = fixture(Some(ORIGINAL));
    fs::set_permissions(fx.path(T), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(fx.install.current(T).is_err());
    symlink(fx.path(T), fx.path(Target::Locale)).unwrap();
    assert!(fx.install.current(Target::Locale).is_err());
}
