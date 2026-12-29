//! Real anonymous pipes, mapped credentials and synthetic /etc. The
//! greeter branch never receives a source path or opens a display.

use super::*;
use niridesk_config::greeter::{self as bg, Bitmap, Request, Size};

fn observed(s: &Sandbox) -> String {
    let mut file = bg::read_public(
        &Directory::open(&s.0.join("etc"), effective_uid()).unwrap(),
        rustix::process::getegid().as_raw(),
    )
    .unwrap();
    if let Some(v) = &mut file {
        v.stamp.uid = 0;
        v.stamp.gid = 0;
    }
    bg::version(file.as_ref())
}

fn run(s: &Sandbox, req: &Request, actor: &str, data: Option<&[u8]>, code: i32) {
    let mut child = s
        .command(actor)
        .arg("/helper")
        .args(req.arguments())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut ready = [0; proof::READY.len()];
    output.read_exact(&mut ready).unwrap();
    assert_eq!(&ready, proof::READY);
    if let Some(payload) = data {
        input.write_all(proof::COMMIT_PREFIX).unwrap();
        input.write_all(payload).unwrap();
    }
    drop(input);
    let mut reply = String::new();
    output.take(256).read_to_string(&mut reply).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(code));
    if code == 0 {
        assert_eq!(reply, proof::receipt(&observed(s)));
    } else {
        assert!(reply.is_empty());
    }
}

#[test]
#[ignore = "requires unprivileged user namespaces and an executable target directory"]
fn isolated_admin_protocol_greeter() {
    let fx = Sandbox::new(PROGRAM);
    let image = Bitmap::from_pixels(
        Size::new(128, 128).unwrap(),
        &vec![0xff; 128 * 128 * 3],
        3,
        128 * 3,
    )
    .unwrap();
    let req = Request {
        operation: Operation::Save,
        base: observed(&fx),
        desired: bg::content(Some(&image)),
        nonce: proof::new_nonce().unwrap(),
    };
    run(&fx, &req, ACTOR, None, 2);
    run(&fx, &req, ACTOR, Some(b"/etc/passwd"), 2);
    let path = fx.0.join(bg::PATH.trim_start_matches('/'));
    assert!(!path.exists());
    run(&fx, &req, ACTOR, Some(image.bytes()), 0);
    assert_eq!(fs::read(&path).unwrap(), image.bytes());
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o644);
    let undo = Request {
        operation: Operation::Undo,
        base: observed(&fx),
        desired: bg::content(None),
        nonce: req.nonce,
    };
    run(&fx, &undo, "4321", Some(b""), 4);
    run(&fx, &undo, ACTOR, Some(b"unexpected"), 1);
    assert_eq!(fs::read(&path).unwrap(), image.bytes());
    run(&fx, &undo, ACTOR, Some(b""), 0);
    assert!(!path.exists());
    run(&fx, &undo, ACTOR, Some(b""), 4);
}
