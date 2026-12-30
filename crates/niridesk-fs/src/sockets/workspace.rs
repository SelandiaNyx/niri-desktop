//! Temporary workspaces for diagnostic IPC peers. Reserve actual socket
//! pathname bytes before creating a directory. The same pinned stage used
//! for validators owns cleanup, including mounted and replaced children.
//! Never fall back to a shared temporary path or transfer a bare path.

use std::cmp::Reverse;
use std::fmt;
use std::io;
use std::os::unix::net::SocketAddr;
use std::path::{Path, PathBuf};

use super::is_safe_base_dir;
use crate::{
    effective_uid, private_runtime_or_temp_dir,
    transaction::{Directory, PrivateStage},
};
use rustix::rand::{GetRandomFlags, getrandom};

// Each character carries six independent bits. Prefer 132 bits, even if
// that means dropping the decorative prefix. A very long private runtime
// root can have room only for the former shortest basename ("nd-1-0").
// A short name is a locator, never proof of ownership. The parent and
// original directory stay open, and claim names use independent randomness.
const FULL: usize = 22;
const MIN: usize = 6;
const PREFIX: &str = "nd-";
const ALPHABET: &[u8; 64] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";

fn capacity(base: &Path, reserve: usize) -> io::Result<usize> {
    if reserve == 0 || reserve > size_of::<libc::sockaddr_un>() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let leaf = "x".repeat(reserve);
    let name = "x".repeat(FULL + PREFIX.len());
    // SocketAddr counts encoded path bytes, separators and final NUL.
    // Never truncate a user-supplied path, including multibyte names.
    for n in (MIN..=name.len()).rev() {
        if SocketAddr::from_pathname(base.join(&name[..n]).join(&leaf)).is_ok() {
            return Ok(n);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "socket workspace path too long",
    ))
}

fn random_name(room: usize) -> io::Result<String> {
    let mut entropy = [0u8; FULL];
    if getrandom(&mut entropy[..], GetRandomFlags::empty())? != FULL {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut name = String::with_capacity(room);
    if room >= FULL + PREFIX.len() {
        name.push_str(PREFIX);
    }
    name.extend(
        entropy
            .into_iter()
            .take(room)
            .map(|byte| ALPHABET[(byte & 63) as usize] as char),
    );
    Ok(name)
}

/// Exclusive 0700 directory for a temporary IPC server. Keep the guard alive
/// through client teardown. Diagnostic sockets can use names up to 32 bytes.
pub struct SocketWorkspace(Box<PrivateStage>);

impl fmt::Debug for SocketWorkspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SocketWorkspace")
            .field(&self.path())
            .finish()
    }
}

impl SocketWorkspace {
    pub fn new() -> io::Result<Self> {
        Self::with_room(32)
    }

    /// Only retire the empty directory. A managed listener must first
    /// withdraw its own socket by identity. Child files are not permitted.
    pub fn for_listener() -> io::Result<Self> {
        let mut workspace = Self::new()?;
        workspace.0.require_empty_on_drop();
        Ok(workspace)
    }

    pub(crate) fn with_room(reserve: usize) -> io::Result<Self> {
        let uid = effective_uid();
        let provided = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let canonical = PathBuf::from(format!("/run/user/{uid}"));
        let mut roots = Vec::new();
        for base in provided.into_iter().chain([canonical]) {
            if is_safe_base_dir(&base, uid, true)
                && let Ok(room) = capacity(&base, reserve)
            {
                roots.push((room, base));
            }
        }
        // Prefer the configured runtime on equal strength. Try a shorter
        // secure root before accepting a reduced random suffix.
        roots.sort_by_key(|(room, _)| Reverse((*room).min(FULL)));
        for (_, base) in roots {
            if let Ok(workspace) = Self::under(&base, reserve) {
                return Ok(workspace);
            }
        }
        Self::under(&private_runtime_or_temp_dir("")?, reserve)
    }

    fn under(base: &Path, reserve: usize) -> io::Result<Self> {
        let room = capacity(base, reserve)?;
        let uid = effective_uid();
        if !is_safe_base_dir(base, uid, true) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        for _ in 0..128 {
            let name = random_name(room)?;
            match Directory::open(base, uid)?.private_stage_named(name) {
                Ok(guard) => return Ok(Self(Box::new(guard))),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "socket workspace busy",
        ))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Verify the public address before offering it to a diagnostic client.
    pub fn verify(&self) -> io::Result<()> {
        self.0.verify()
    }

    /// Create a broker input once. The returned directory descriptor is
    /// CLOEXEC. A direct child can chdir to /proc/self/fd/N before exec
    /// and use relative inputs and output paths without inheriting the fd.
    pub fn prepare_child(
        &self,
        name: &std::ffi::OsStr,
        data: &[u8],
    ) -> io::Result<std::os::fd::OwnedFd> {
        self.verify()?;
        self.0.create_output(name, data)?;
        self.verify()?;
        self.0.directory().duplicate_private_for_child()
    }
}

impl std::ops::Deref for SocketWorkspace {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        self.path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixListener;

    #[test]
    fn multiple_exclusive_directories_fit_real_socket_budget_and_clean_up() -> io::Result<()> {
        let first = SocketWorkspace::new()?;
        let second = SocketWorkspace::new()?;
        assert_ne!(first.path(), second.path());
        assert_eq!(fs::metadata(first.path())?.mode() & 0o777, 0o700);
        let path = first.join("x".repeat(32));
        let server = UnixListener::bind(&path)?;
        drop(server);
        drop(first);
        assert!(!path.exists());
        assert!(second.path().exists());
        assert!(SocketWorkspace::under(&second.join("长".repeat(42)), 32).is_err());
        assert!(fs::read_dir(second.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn listener_directories_require_separate_socket_cleanup() -> io::Result<()> {
        let guard = SocketWorkspace::for_listener()?;
        let path = guard.path().to_owned();
        assert!(
            guard
                .prepare_child(std::ffi::OsStr::new("untracked"), b"")
                .is_err()
        );
        let sock = guard.join("socket");
        let server = UnixListener::bind(&sock)?;
        drop(server);
        drop(guard);
        // Deliberately leave the socket behind, simulating a new occupant.
        assert!(sock.exists());
        fs::remove_file(&sock)?;
        fs::remove_dir(path)?;
        let guard = SocketWorkspace::for_listener()?;
        let path = guard.path().to_owned();
        drop(guard);
        assert!(!path.exists());
        Ok(())
    }

    fn maximum() -> usize {
        (1..size_of::<libc::sockaddr_un>())
            .take_while(|n| SocketAddr::from_pathname("x".repeat(*n)).is_ok())
            .last()
            .unwrap()
    }

    #[test]
    fn byte_budget_counts_unicode_separators_terminator_and_optional_prefix() {
        for reserve in [32, 48, 64] {
            for room in [
                MIN - 1,
                MIN,
                12,
                FULL - 1,
                FULL,
                FULL + 1,
                FULL + PREFIX.len(),
            ] {
                let len = maximum() - reserve - room - 2;
                let base = PathBuf::from(format!("/é{}", "x".repeat(len - 3)));
                let available = capacity(&base, reserve);
                if room < MIN {
                    assert!(available.is_err());
                    continue;
                }
                let name = random_name(available.unwrap()).unwrap();
                assert_eq!(
                    name.len(),
                    if room == FULL + PREFIX.len() {
                        room
                    } else {
                        room.min(FULL)
                    }
                );
                assert!(name.bytes().all(|b| ALPHABET.contains(&b)));
                assert!(
                    SocketAddr::from_pathname(base.join(name).join("x".repeat(reserve))).is_ok()
                );
            }
        }
        assert!(capacity(Path::new("/a"), usize::MAX).is_err());
    }

    #[test]
    fn shortest_compatible_name_binds_an_actual_maximum_length_socket() -> io::Result<()> {
        let top = SocketWorkspace::new()?;
        let reserve = maximum() - top.as_os_str().len() - MIN - 2;
        let guard = SocketWorkspace::under(top.path(), reserve)?;
        assert_eq!(guard.file_name().unwrap().len(), MIN);
        let socket = guard.join("x".repeat(reserve));
        assert_eq!(socket.as_os_str().len(), maximum());
        let listener = UnixListener::bind(&socket)?;
        drop(listener);
        drop(guard);
        assert!(!socket.exists());
        assert!(SocketWorkspace::under(top.path(), reserve + 1).is_err());
        assert!(fs::read_dir(top.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn old_and_new_occupants_survive_reuse_and_cannot_receive_config_writes() -> io::Result<()> {
        use std::ffi::OsStr;
        use std::os::unix::fs::{DirBuilderExt, symlink};
        for swap_parent in [false, true] {
            let fixture = SocketWorkspace::new()?;
            let base = fixture.join("p");
            fs::DirBuilder::new().mode(0o700).create(&base)?;
            let guard = SocketWorkspace::under(&base, 8)?;
            let public = guard.path().to_owned();
            let config = OsStr::new("bus.conf");
            use std::os::fd::AsRawFd;
            let fd = guard.prepare_child(config, b"reviewed")?;
            let pinned = PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
            assert!(guard.prepare_child(config, b"new").is_err());
            let moved = fixture.join("old");
            let original = if swap_parent {
                fs::rename(&base, &moved)?;
                fs::create_dir(fixture.join("other"))?;
                symlink(fixture.join("other"), &base)?;
                moved.join(public.file_name().unwrap())
            } else {
                fs::rename(&public, &moved)?;
                moved
            };
            fs::DirBuilder::new().mode(0o700).create(&public)?;
            fs::write(public.join("owner"), b"new")?;
            assert!(guard.verify().is_err());
            assert!(guard.prepare_child(config, b"wrong").is_err());
            assert_eq!(fs::read(pinned.join(config))?, b"reviewed");
            drop(guard);
            assert_eq!(fs::read(public.join("owner"))?, b"new");
            assert!(!public.join(config).exists());
            assert_eq!(fs::read(original.join(config))?, b"reviewed");
        }
        Ok(())
    }
}
