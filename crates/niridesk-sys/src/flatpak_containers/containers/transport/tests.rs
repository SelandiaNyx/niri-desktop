//! Command plans and selected engine evidence, no process execution.
use super::*;

#[test]
fn rejects_remote_contexts_and_nonstandard_hosts() {
    let user = Path::new("/run/user/1234/docker.sock");
    assert_eq!(
        docker_path(None, None, Some(user), true).unwrap(),
        Path::new("/run/docker.sock")
    );
    assert_eq!(docker_path(None, None, Some(user), false).unwrap(), user);
    for (context, host) in [
        (Some("production"), None),
        (None, Some("ssh://host")),
        (None, Some("tcp://server")),
        (None, Some("unix:///custom/proxy.sock")),
        (Some("default"), Some("tcp://server")),
    ] {
        assert_eq!(
            docker_path(context, host, Some(user), true),
            Err(Issue::Remote)
        );
    }
}

#[test]
fn identify_actual_engine_and_refuse_remote_service() {
    assert!(check_docker(r#"[{"Name":"Engine"}]"#).is_ok());
    assert_eq!(
        check_docker(r#"[{"Name":"Podman Engine"}]"#),
        Err(Issue::WrongRuntime)
    );
    assert_eq!(check_podman("true\t\"/data\"\n"), Err(Issue::Remote));
    assert_eq!(
        check_podman("false\t\"/data\"\n").unwrap(),
        Path::new("/data")
    );
}

fn args(cmd: &Command) -> Vec<String> {
    cmd.as_std()
        .get_args()
        .map(|v| v.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn command_plans_have_explicit_local_destinations_and_no_name_fallback() {
    let id = "ab".repeat(32);
    for runtime in [Runtime::Docker, Runtime::Podman] {
        // Unresolvable name is deliberate. These tests never spawn anything.
        let mut list = Command::new("unavailable-fixture");
        select(
            &mut list,
            (runtime == Runtime::Docker).then_some(Path::new("/run/docker.sock")),
        );
        assert_eq!(arguments(&mut list, runtime, Call::List), Ok(PROBE_TIMEOUT));
        let list_args = args(&list);
        assert!(list_args.iter().any(|v| v == "--no-trunc"));
        if runtime == Runtime::Docker {
            assert_eq!(&list_args[..2], ["--host", "unix:///run/docker.sock"]);
        } else {
            assert_eq!(list_args[0], "--remote=false");
            let host = list
                .as_std()
                .get_envs()
                .find(|(k, _)| *k == "CONTAINER_HOST")
                .unwrap()
                .1;
            assert_eq!(host, Some(std::ffi::OsStr::new("unix:///dev/null")));
        }
        for action in [
            ContainerAction::Start,
            ContainerAction::Stop,
            ContainerAction::Restart,
        ] {
            let mut change = Command::new("unavailable-fixture");
            assert_eq!(
                arguments(&mut change, runtime, Call::Change(&id, action)),
                Ok(CONTAINER_CTRL_TIMEOUT)
            );
            assert_eq!(args(&change), ["container", action.subcommand(), "--", &id]);
        }
        let mut inspect = Command::new("unavailable-fixture");
        assert_eq!(
            arguments(
                &mut inspect,
                runtime,
                Call::Inspect(std::slice::from_ref(&id))
            ),
            Ok(PROBE_TIMEOUT)
        );
        let formatted = args(&inspect);
        assert_eq!(formatted[2], "--format");
        assert!(formatted[3].contains(".State.StartedAt"));
        assert!(!formatted[3].contains(".Config"));
        assert_eq!(&formatted[4..], ["--", id.as_str()]);
        let mut logs = Command::new("unavailable-fixture");
        assert_eq!(
            arguments(&mut logs, runtime, Call::Logs(&id, 80)),
            Ok(LOGS_TIMEOUT)
        );
        assert_eq!(
            args(&logs),
            [
                "container",
                "logs",
                "--timestamps",
                "--tail",
                "80",
                "--",
                &id
            ]
        );
        for invalid in [
            "--latest",
            "demo",
            &id[..12],
            &id.to_uppercase(),
            "",
            &"g".repeat(64),
        ] {
            let mut blocked = Command::new("unavailable-fixture");
            assert_eq!(
                arguments(
                    &mut blocked,
                    runtime,
                    Call::Change(invalid, ContainerAction::Stop)
                ),
                Err(Issue::Ambiguous)
            );
            assert_eq!(
                arguments(&mut blocked, runtime, Call::Logs(invalid, 1)),
                Err(Issue::Ambiguous)
            );
        }
    }
}

#[test]
fn socket_anchor_refuses_links_wrong_owners_and_world_writable_endpoints() {
    use crate::fs_safe::{effective_uid, sockets::SocketWorkspace};
    use std::os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    };
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.join("fake.sock");
    let owner = effective_uid();
    assert_eq!(socket(&path, owner), Err(Issue::Offline));
    let _socket = UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let first = socket(&path, owner).unwrap();
    assert_eq!(
        socket(&path, owner.wrapping_add(1)),
        Err(Issue::WrongRuntime)
    );
    let link = dir.join("redirect.sock");
    symlink(&path, &link).unwrap();
    assert_eq!(socket(&link, owner), Err(Issue::WrongRuntime));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(socket(&path, owner), Err(Issue::WrongRuntime));
    fs::remove_file(&path).unwrap();
    let _other = UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_ne!(first, socket(&path, owner).unwrap());
}

#[test]
fn storage_anchors_must_be_owned_private_directories_and_remain_so() {
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = SocketWorkspace::new().unwrap();
    let storage = dir.join("storage");
    fs::create_dir(&storage).unwrap();
    fs::set_permissions(&storage, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(storage_stamp(&storage).is_ok());
    let link = dir.join("link");
    symlink(&storage, &link).unwrap();
    assert_eq!(storage_stamp(&link), Err(Issue::WrongRuntime));
    fs::set_permissions(&storage, fs::Permissions::from_mode(0o707)).unwrap();
    assert_eq!(storage_stamp(&storage), Err(Issue::WrongRuntime));
    for path in ["/", "relative/path", "/a/../b"] {
        assert_eq!(
            check_podman(&format!("false\t\"{path}\"")),
            Err(Issue::WrongRuntime)
        );
    }
}
