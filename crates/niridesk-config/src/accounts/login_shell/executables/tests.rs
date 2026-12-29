//! File fixtures under a private temporary directory. No real shells are
//! inspected, parsed as account data, copied or executed.

use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn fixture(root: &Path, path: &str) {
    let mut bytes = [0_u8; 120];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[16..24].copy_from_slice(&[3, 0, 62, 0, 1, 0, 0, 0]);
    bytes[24] = 1;
    bytes[32] = 64;
    bytes[52..58].copy_from_slice(&[64, 0, 56, 0, 1, 0]);
    let binary = root.join(path);
    fs::write(&binary, bytes).unwrap();
    mode(&binary, 0o755);
}

#[test]
fn arch_alias_and_direct_elf_are_bound_to_their_own_files() {
    let uid = niridesk_fs::effective_uid();
    let base = std::env::temp_dir().join(format!("nd-test-{}", proof::new_nonce().unwrap()));
    fs::create_dir(&base).unwrap();
    mode(&base, 0o700);
    let root = base.join("fixture");
    for dir in ["", "usr", "usr/bin"] {
        fs::create_dir(root.join(dir)).unwrap();
        mode(&root.join(dir), 0o755);
    }
    symlink("usr/bin", root.join("bin")).unwrap();
    symlink("bash", root.join("usr/bin/sh")).unwrap();
    fixture(&root, "usr/bin/bash");
    fixture(&root, "usr/bin/chsh");
    let shell = |s: &str| inspect(&root, uid, s, false);
    let bash = root.join("usr/bin/bash");
    let before = shell("/bin/sh").unwrap();
    assert!(shell("/usr/bin/bash").is_some());
    assert!(shell("/usr/bin/chsh").is_none());
    assert!(inspect(&root, uid.wrapping_add(1), "/bin/sh", false).is_none());
    mode(&root.join("usr/bin/chsh"), 0o4755);
    assert!(inspect(&root, uid, CHSH, true).is_some());
    assert!(inspect(&root, uid, "/bin/sh", true).is_none());
    for bits in [0o777, 0o775, 0o750, 0o4755, 0o2755, 0o644] {
        mode(&bash, bits);
        assert!(shell("/bin/sh").is_none());
    }
    mode(&bash, 0o755);
    mode(&root.join("usr"), 0o775);
    assert!(shell("/bin/sh").is_none());
    mode(&root.join("usr"), 0o755);
    fs::hard_link(&bash, root.join("usr/bin/alias")).unwrap();
    assert!(shell("/bin/sh").is_none());
    fs::remove_file(root.join("usr/bin/alias")).unwrap();
    fixture(&root, "usr/bin/other");
    fs::rename(root.join("usr/bin/other"), &bash).unwrap();
    assert_ne!(shell("/bin/sh").as_ref(), Some(&before));
    for link in [
        "../bin/bash",
        "/tmp/bash",
        "nologin",
        "sh",
        "false",
        "/bin/../bin/bash",
    ] {
        let sh = root.join("usr/bin/sh");
        fs::remove_file(&sh).unwrap();
        symlink(link, &sh).unwrap();
        assert!(shell("/bin/sh").is_none(), "{link}");
    }
    for script in [b"#!/bin/sh\n".as_slice(), b"\x7fELF", &[0; 128]] {
        fs::write(&bash, script).unwrap();
        assert!(shell("/bin/bash").is_none());
    }
    fs::remove_dir_all(base).unwrap();
}
