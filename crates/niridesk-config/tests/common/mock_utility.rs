//! Tiny synthetic tool compiled only by the ignored namespace test.
//! No command interpreter. No arguments are ever used as paths or content.
//! Every target is under the sealed synthetic root created by this run.

use std::{env, fs, path::Path, process};

fn main() {
    // The helper runs as PID 1 in a new namespace. An unprivileged parent
    // staged a random per-test seal inside its private, synthetic root.
    assert_eq!(process::id(), 2);
    assert!(!Path::new("/proc/self").exists());
    assert_eq!(
        fs::read_to_string("/fixture/seal").unwrap(),
        env!("TEST_ROOT_SEAL")
    );
    assert_eq!(env::current_dir().unwrap(), Path::new("/"));
    assert_eq!(env::var("PATH").unwrap(), "/usr/bin");
    assert_eq!(env::var("LC_ALL").unwrap(), "C");
    assert!(env::var_os("PKEXEC_UID").is_none());
    assert!(env::var_os("PRIVATE_SAMPLE").is_none());
    let actual = env::args().skip(1).collect::<Vec<_>>().join("\n");
    assert_eq!(actual, fs::read_to_string("/fixture/args").unwrap());
    fs::write("/fixture/invoked", b"yes").unwrap();
    // All replacements are pre-seeded fixtures. Omitting one simulates
    // a no-op or partial update. Each mock has its own fixed write set.
    let leaves: &[&str] = match env::args().next().as_deref() {
        Some("/usr/bin/gpasswd") => &["group", "gshadow"],
        Some("/usr/bin/chsh") => &["passwd"],
        _ => panic!("unexpected synthetic tool"),
    };
    for leaf in leaves {
        let staged = Path::new("/fixture").join(leaf);
        if staged.try_exists().unwrap() {
            fs::rename(staged, Path::new("/etc").join(leaf)).unwrap();
        }
    }
}
