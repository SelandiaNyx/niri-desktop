//! Real filesystem and AF_UNIX checks. Use only private disposable directories.
//! Simulate a replacement between probe and publication without timing races.

use super::*;
use crate::sockets::SocketWorkspace;
use std::os::unix::fs::symlink;

#[test]
fn all_address_bytes_are_available_to_the_published_name() -> io::Result<()> {
    let work = SocketWorkspace::new()?;
    let mut path = work.join("s");
    while SocketAddr::from_pathname(
        path.with_file_name("s".repeat(path.file_name().unwrap().len() + 1)),
    )
    .is_ok()
    {
        path.set_file_name("s".repeat(path.file_name().unwrap().len() + 1));
    }
    let socket = bind_owner_socket(&path, BindPolicy::RecoverStale, |_| {})?;
    let meta = fs::symlink_metadata(&path)?;
    assert_eq!(meta.mode() & 0o777, 0o600);
    let pinned = socket.publication.node.metadata()?;
    assert_eq!((meta.dev(), meta.ino()), (pinned.dev(), pinned.ino()));
    let client = UnixStream::connect(&path)?;
    let _ = socket.listener.accept()?;
    drop(client);
    let busy = bind_owner_socket(&path, BindPolicy::RecoverStale, |_| {}).unwrap_err();
    assert_eq!(busy.kind(), io::ErrorKind::AddrInUse);
    drop(socket);
    let _second = bind_owner_socket(&path, BindPolicy::RecoverStale, |_| {})?;
    path.set_file_name("s".repeat(path.file_name().unwrap().len() + 1));
    let err = bind_owner_socket(&path, BindPolicy::RecoverStale, |_| {}).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(fs::read_dir(work.path())?.count(), 1);
    Ok(())
}

#[test]
fn changed_stale_candidate_is_restored_and_never_discarded() -> io::Result<()> {
    let work = SocketWorkspace::new()?;
    let path = work.join("svc");
    drop(UnixListener::bind(&path)?);
    let identity = inspect(&path, |_| {})?.unwrap();
    fs::rename(&path, work.join("abandoned"))?;
    fs::write(&path, b"unrelated")?;
    let parent = directory(work.path())?;
    let stage = Stage::create(&parent)?;
    assert!(
        stage
            .publish(&parent, OsStr::new("svc"), Some(identity))
            .is_err()
    );
    drop(stage);
    assert_eq!(fs::read(&path)?, b"unrelated");
    assert_eq!(fs::read_dir(work.path())?.count(), 2);
    Ok(())
}

#[test]
fn existing_file_symlink_and_live_socket_are_preserved() -> io::Result<()> {
    let work = SocketWorkspace::new()?;
    let path = work.join("data");
    fs::write(&path, b"unchanged")?;
    let link = work.join("link");
    symlink(&path, &link)?;
    for node in [&path, &link] {
        for policy in [BindPolicy::CreateNew, BindPolicy::RecoverStale] {
            assert_eq!(
                bind_owner_socket(node, policy, |_| {}).unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
        }
    }
    let live = work.join("live");
    let listener = UnixListener::bind(&live)?;
    assert_eq!(
        bind_owner_socket(&live, BindPolicy::CreateNew, |_| {})
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    let _client = UnixStream::connect(&live)?;
    listener.set_nonblocking(true)?;
    let _ = listener.accept()?;
    assert_eq!(fs::read(link)?, b"unchanged");
    assert_eq!(fs::read_dir(work.path())?.count(), 3);
    Ok(())
}

#[test]
fn concurrent_publishers_keep_one_owner() -> io::Result<()> {
    let work = SocketWorkspace::new()?;
    let path = work.join("one");
    let results = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| bind_owner_socket(&path, BindPolicy::RecoverStale, |_| {})))
            .collect();
        tasks
            .into_iter()
            .map(|task| task.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let owner = results.iter().find_map(|r| r.as_ref().ok()).unwrap();
    let meta = fs::symlink_metadata(&path)?;
    let pinned = owner.publication.node.metadata()?;
    assert_eq!((meta.dev(), meta.ino()), (pinned.dev(), pinned.ino()));
    assert_eq!(fs::read_dir(work.path())?.count(), 1);
    Ok(())
}

#[test]
fn cleanup_follows_only_the_open_parent_and_never_its_replacement() -> io::Result<()> {
    let work = SocketWorkspace::new()?;
    let original = work.join("before");
    let moved = work.join("after");
    let path = original.join("service");
    let owner = bind_owner_socket(&path, BindPolicy::CreateNew, |_| {})?;
    fs::rename(&original, &moved)?;
    let other = bind_owner_socket(&path, BindPolicy::CreateNew, |_| {})?;
    owner.publication.remove_if_owned()?;
    assert!(!moved.join("service").exists());
    let _client = UnixStream::connect(&path)?;
    let _ = other.listener.accept()?;
    other.publication.remove_if_owned()?;
    assert!(!path.exists());
    Ok(())
}
