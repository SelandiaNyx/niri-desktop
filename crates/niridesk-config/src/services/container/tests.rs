//! In-memory system/user managers with isolated workload evidence. No
//! process, filesystem, session manager, real endpoint or Polkit accesses.

use super::*;
use Action::*;
use serde_json::json;

#[derive(Default)]
struct Fake {
    running: bool,
    socket: bool,
    session: bool,
    linked: bool,
    epoch: u32,
    alternate: bool,
    docker_busy: bool,
    api: bool,
    custom: bool,
    missing: bool,
    malformed: bool,
    startup: Option<&'static str>,
    service_socket: bool,
    public_socket: bool,
    reads: usize,
    bus: usize,
    docker: usize,
}

fn record(name: &str, running: bool, epoch: u32) -> String {
    let socket = name.ends_with(".socket");
    let phase = if running { "active" } else { "inactive" };
    let state = if running {
        if socket { "listening" } else { "running" }
    } else {
        "dead"
    };
    let mut properties = String::new();
    if socket {
        let (path, unit) = if name == "docker.socket" {
            ("/run/docker.sock", "docker.service")
        } else {
            ("/run/podman/podman.sock", "podman.service")
        };
        properties.push_str(&format!("Triggers={unit}\nListen={path} (Stream)\nSocketUser=\nSocketGroup=\nSocketMode=0660\nDirectoryMode=0700\nAccept=no\n"))
    } else {
        let pid = if running { 451 } else { 0 };
        properties.push_str(&format!("Triggers=\nMainPID={pid}\n"));
    }
    format!(
        "Id={name}\nLoadState=loaded\nActiveState={phase}\nSubState={state}\nUnitFileState=disabled\nJob=\nInvocationID=00ffeedd1122334400ffeedd11223344\nStateChangeTimestampMonotonic={epoch}\nFragmentPath=/usr/lib/systemd/system/{name}\nDropInPaths=\nTransient=no\nNeedDaemonReload=no\nTriggeredBy=\nRequires=basic.target\nWants=network-online.target\nBoundBy=\nRequiredBy=\nConsistsOf=\nPropagatesStopTo=\nConflicts=shutdown.target\n{properties}"
    )
}

impl Monitor for Fake {
    fn query(&mut self, endpoint: Endpoint, args: &[&str]) -> Result<String> {
        if endpoint == Endpoint::Bus {
            self.bus += 1;
            assert_eq!(
                &args[..3],
                &[
                    "--system",
                    "--auto-start=no",
                    "--allow-interactive-authorization=no"
                ]
            );
            assert_eq!(args[7], "org.freedesktop.DBus");
            assert_eq!(args[10], "NameHasOwner");
            assert_eq!(args[12], "id.waydro.Container");
            if self.malformed {
                return Ok(json!({"type":"b","data":[false,true]}).to_string());
            }
            return Ok(json!({"type":"b","data":[self.session]}).to_string());
        }
        self.reads += 1;
        assert_eq!(&args[..4], &["show", "--all", SHOW, "--"]);
        let mut output = Vec::new();
        for name in &args[4..] {
            if self.missing && *name == "podman.socket" {
                continue;
            }
            let active = if endpoint == Endpoint::User {
                self.alternate
            } else if UNITS.contains(name) {
                self.running
            } else if *name == "docker.socket" {
                self.socket
            } else if *name == "podman.service" {
                self.api
            } else {
                self.alternate && matches!(*name, "virtqemud.socket" | "virtproxyd.socket")
            };
            let mut block = record(name, active, self.epoch);
            if let Some(mode) = self.startup {
                block = block.replace("UnitFileState=disabled", &format!("UnitFileState={mode}"));
            }
            if self.service_socket && *name == "docker.service" {
                block = block
                    .replace(
                        "Requires=basic.target",
                        "Requires=basic.target docker.socket",
                    )
                    .replace(
                        "Wants=network-online.target",
                        "Wants=network-online.target containerd.service",
                    )
                    .replace("TriggeredBy=\n", "TriggeredBy=docker.socket\n");
            }
            if self.public_socket {
                block = block.replace("SocketMode=0660", "SocketMode=0666");
            }
            if self.linked {
                block = block.replace("BoundBy=\n", "BoundBy=other.service\n")
            }
            if self.custom {
                block = block.replace(
                    "DropInPaths=\n",
                    "DropInPaths=/etc/systemd/system/modified.conf\n",
                )
            }
            output.push(block);
        }
        Ok(output.join("\n"))
    }
    fn docker_idle(&mut self, pid: u32) -> Result<String> {
        assert_eq!(pid, 451);
        self.docker += 1;
        if self.docker_busy {
            Err(Reason::Workload)
        } else {
            Ok("same-socket".into())
        }
    }
}

#[test]
fn passive_status_separates_user_and_system_and_isolates_missing_rows() {
    let mut io = Fake {
        missing: true,
        alternate: true,
        ..Fake::default()
    };
    let [docker, podman, waydroid, libvirt] = list(&mut io, false);
    assert!(podman.is_err());
    assert!(docker.unwrap().permits(Start).is_ok());
    assert!(waydroid.unwrap().permits(Enable).is_ok());
    assert_eq!(libvirt.unwrap().permits(Start), Err(Reason::Alternative));
    let users = list(&mut io, true);
    let rootless = users[0].as_ref().unwrap();
    assert!(rootless.alternative());
    assert_eq!(rootless.permits(Start), Err(Reason::Invalid));
    assert_eq!((io.reads, io.bus, io.docker), (2, 0, 0))
}

#[test]
fn linked_or_temporarily_enabled_rootless_units_protect_the_alternative() {
    for startup in ["enabled-runtime", "linked", "linked-runtime", "generated"] {
        let mut io = Fake {
            startup: Some(startup),
            ..Default::default()
        };
        assert!(read(&mut io, Kind::Docker, true).unwrap().alternative());
        assert!(read(&mut io, Kind::Libvirt, false).unwrap().alternative());
        assert_eq!((io.bus, io.docker), (0, 0));
    }
}

#[test]
fn standard_system_sockets_can_start_but_public_api_permissions_never_pass() {
    for kind in [Kind::Docker, Kind::Podman] {
        let mut io = Fake {
            service_socket: true,
            ..Default::default()
        };
        let normal = read(&mut io, kind, false).unwrap();
        assert_eq!(normal.permits(Start), Ok(()));
        assert_eq!(normal.permits(Enable), Ok(()));
        io.public_socket = true;
        let exposed = read(&mut io, kind, false).unwrap();
        assert_eq!(exposed.permits(Start), Err(Reason::Socket));
        assert_eq!(exposed.permits(Enable), Err(Reason::Socket));
        assert_eq!((io.bus, io.docker), (0, 0));
    }
}

#[test]
fn docker_stop_needs_idle_daemon_and_no_activation_socket() {
    let mut io = Fake {
        running: true,
        socket: true,
        ..Fake::default()
    };
    let state = read(&mut io, Kind::Docker, false).unwrap();
    assert_eq!(review(&mut io, &state, Stop), Err(Reason::Socket));
    assert!(review(&mut io, &state, Enable).is_ok());
    assert_eq!(io.docker, 0);
    io.socket = false;
    let state = read(&mut io, Kind::Docker, false).unwrap();
    io.docker_busy = true;
    assert_eq!(review(&mut io, &state, Stop), Err(Reason::Workload));
    io.docker_busy = false;
    assert!(review(&mut io, &state, Stop).is_ok());
    io.epoch += 1;
    assert_eq!(review(&mut io, &state, Stop), Err(Reason::Changed));
    assert_eq!(io.docker, 2, "a stale manager must not be queried");
}

#[test]
fn podman_api_is_not_the_current_users_engine_or_a_container_count() {
    let mut io = Fake {
        running: true,
        api: true,
        ..Fake::default()
    };
    let state = read(&mut io, Kind::Podman, false).unwrap();
    assert!(state.socket_active());
    assert_eq!(state.permits(Stop), Err(Reason::Workload));
    io.api = false;
    let state = read(&mut io, Kind::Podman, false).unwrap();
    assert!(review(&mut io, &state, Stop).is_ok());
    assert_eq!((io.docker, io.bus), (0, 0))
}

#[test]
fn waydroid_never_stops_an_untracked_android_container_or_starts_a_second_manager() {
    let mut io = Fake::default();
    let idle = read(&mut io, Kind::Waydroid, false).unwrap();
    assert!(review(&mut io, &idle, Start).is_ok());
    io.session = true;
    assert_eq!(review(&mut io, &idle, Start), Err(Reason::Alternative));
    io.malformed = true;
    assert_eq!(review(&mut io, &idle, Start), Err(Reason::Unavailable));
    io.running = true;
    io.bus = 0;
    let active = read(&mut io, Kind::Waydroid, false).unwrap();
    for session in [false, true] {
        io.session = session;
        assert_eq!(review(&mut io, &active, Stop), Err(Reason::UnknownWorkload));
        assert!(review(&mut io, &active, Enable).is_ok());
    }
    assert_eq!(io.bus, 0);
}

#[test]
fn never_infer_empty_guests_or_stop_a_dependent_workload() {
    let mut io = Fake {
        running: true,
        ..Fake::default()
    };
    let state = read(&mut io, Kind::Libvirt, false).unwrap();
    assert_eq!(state.permits(Stop), Err(Reason::UnknownWorkload));
    for kind in Kind::ALL {
        io.custom = false;
        io.linked = true;
        let state = read(&mut io, kind, false).unwrap();
        assert!(state.permits(Stop).is_err());
        assert!(state.permits(Restart).is_err());
        io.custom = true;
        let changed = read(&mut io, kind, false).unwrap();
        assert_ne!(changed.revision(), state.revision());
        assert_eq!(changed.permits(Enable), Err(Reason::External))
    }
    assert_eq!((io.docker, io.bus), (0, 0))
}
