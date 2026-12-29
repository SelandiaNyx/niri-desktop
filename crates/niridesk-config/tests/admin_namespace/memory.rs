//! Refuse fake procfs and sysfs nodes even if path, mode, owner and
//! preview match. Only files in the private chroot are accessible.

use super::{ACTOR, PROGRAM, Sandbox};
use niridesk_config::{
    memory::{
        Edit, Field, Group,
        live::{Image, LiveRequest, Reading},
    },
    proof::{self, Operation},
};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::process::Stdio;

#[test]
#[ignore = "requires unprivileged user namespaces and an executable target directory"]
fn ordinary_files_at_kernel_paths_are_never_written() {
    let fx = Sandbox::new(PROGRAM);
    fs::create_dir(fx.0.join("run")).unwrap();
    for (group, field, raw, after) in [
        (Group::VirtualMemory, Field::Swappiness, "80\n", "10"),
        (
            Group::HugePages,
            Field::Enabled,
            "always [madvise] never\n",
            "never",
        ),
    ] {
        let relative = field.node().strip_prefix('/').unwrap();
        fx.seed(relative, raw);
        let path = fx.0.join(relative);
        let meta = fs::metadata(&path).unwrap();
        let image = Image::capture(group, |f| {
            if f != field {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            Reading::parse(f, (meta.dev(), meta.ino()), raw, None)
        });
        let next = image
            .edited(&Edit::new(group, [(field, after)]).unwrap())
            .unwrap();
        let req = LiveRequest {
            group,
            operation: Operation::Save,
            base: image.version().unwrap(),
            desired: next.version().unwrap(),
            nonce: proof::new_nonce().unwrap(),
        };
        let mut child = fx
            .command(ACTOR)
            .arg("/helper")
            .args(req.arguments())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut output = child.stdout.take().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut hello = [0; proof::READY.len()];
        output.read_exact(&mut hello).unwrap();
        assert_eq!(hello, proof::READY);
        input.write_all(proof::COMMIT_PREFIX).unwrap();
        input.write_all(next.encode().unwrap().as_bytes()).unwrap();
        drop(input);
        let mut tail = String::new();
        output.take(256).read_to_string(&mut tail).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(2));
        assert!(tail.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }
}
