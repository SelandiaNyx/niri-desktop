//! Identify a real Fcitx desktop program without launching it. The
//! upstream configtool shell helper may only open a folder or offer to
//! install another package. Its mere presence does not establish that a
//! preferences window exists. All checks run on a worker after discovery.

use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

fn executable(path: &Path, trusted: impl Fn(&Path) -> bool) -> bool {
    // Trust comes from ownership/mode checks on every path component.
    // ELF magic only distinguishes a program from a dispatching script.
    if !trusted(path) {
        return false;
    }
    let Ok(mut program) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
    else {
        return false;
    };
    let mut magic = [0; 4];
    program.metadata().is_ok_and(|meta| meta.is_file())
        && program.read_exact(&mut magic).is_ok()
        && magic == *b"\x7fELF"
}

pub(super) fn native(name: &str) -> Option<PathBuf> {
    let path = crate::cmd_env::resolve_abs_bin_in_path(name)?;
    executable(&path, crate::polkit::trusted_executable).then_some(path)
}

fn choose(resolve: impl Fn(&str) -> Option<PathBuf>) -> Option<(&'static str, PathBuf)> {
    ["fcitx5-config-qt", "fcitx5-configtool"]
        .into_iter()
        .find_map(|name| resolve(name).map(|path| (name, path)))
}

pub(super) fn preferences() -> Option<(&'static str, PathBuf)> {
    choose(native)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn a_dispatcher_or_an_untrusted_binary_does_not_supply_a_preferences_window() {
        let dir = SocketWorkspace::new().unwrap();
        let file = dir.join("fcitx5-configtool");
        let qt = dir.join("fcitx5-config-qt");
        let resolve = |name: &str| {
            let path = dir.join(name);
            executable(&path, |_| true).then_some(path)
        };
        fs::write(&file, "#!/bin/sh\nexit 1\n").unwrap();
        assert!(choose(resolve).is_none());
        fs::write(&file, b"\x7fELFsynthetic-not-executable").unwrap();
        assert!(!executable(&file, |_| false));
        assert_eq!(choose(resolve).unwrap().1, file);
        symlink(&file, &qt).unwrap();
        assert_eq!(choose(resolve).unwrap().1, file);
        fs::remove_file(&qt).unwrap();
        fs::write(&qt, b"\x7fELFsynthetic-only").unwrap();
        assert_eq!(choose(resolve).unwrap().1, qt);
    }
}
