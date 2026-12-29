//! In-process fake manager with a private replay lock. Nothing in this
//! module opens a bus, inspects network state, reads /etc or runs a tool.

use super::*;
use firewall::{Action, Inspection, Port};
use niridesk_fs::sockets::SocketWorkspace;

#[derive(Default)]
struct Fake {
    actor: u32,
    enabled: bool,
    v4: bool,
    live: bool,
    remote: bool,
    other: bool,
    missing: bool,
    drift: bool,
    partial: bool,
    rollback: bool,
    unexpected: bool,
    reads: usize,
    writes: usize,
}

fn rules(exists: bool) -> String {
    let rule = if exists {
        "### tuple ### allow tcp 8221:8222 0.0.0.0/0 any 0.0.0.0/0 in\n-A ufw-user-input -p tcp -m multiport --dports 8221:8222 -j ACCEPT\n"
    } else {
        ""
    };
    format!("*filter\n### RULES ###\n{rule}### END RULES ###\nCOMMIT\n")
}

impl Monitor for Fake {
    fn actor(&self) -> u32 {
        self.actor
    }
    fn installed(&self, tool: Tool) -> bool {
        tool != Tool::Daemon && tool != Tool::Offline
    }
    fn read(&mut self, file: File) -> Result<String> {
        self.reads += 1;
        Ok(match file {
            File::Config => format!("ENABLED={}\n", if self.enabled { "yes" } else { "no" }),
            File::Defaults => format!("IPV6=yes\n{}", if self.drift { "# changed\n" } else { "" }),
            File::Ipv4 => rules(self.v4),
            File::Ipv6 => rules(false),
        })
    }
    fn query(&mut self, tool: Tool, args: &[&str]) -> Result<String> {
        self.reads += 1;
        match (tool, args[0]) {
            (Tool::Systemctl, "show") => {
                let names = args.split(|a| *a == "--").nth(1).unwrap();
                Ok(names.iter().map(|n|{
                    let loaded=*n=="ufw.service"||self.other&&*n=="nftables.service";
                    let state=if loaded{"loaded"}else{"not-found"};
                    let policy=if !loaded{""}else if *n=="ufw.service"{"disabled"}else{"enabled"};
                    format!("Id={n}\nJob=\nUnitFileState={policy}\nLoadState={state}\nActiveState=inactive\nInvocationID=\nStateChangeTimestampMonotonic=1\n")
                }).collect::<Vec<_>>().join("\n"))
            }
            (Tool::Systemctl, "list-units") => Ok(String::new()),
            (Tool::Loginctl, "list-sessions") => Ok("1 1001\n".into()),
            (Tool::Loginctl, "show-session") => Ok(if self.remote { "yes" } else { "no" }.into()),
            (Tool::Busctl, "--system") => {
                assert!(args.contains(&"--auto-start=no"));
                assert!(args.contains(&"NameHasOwner"));
                Ok(r#"{"type":"b","data":[false]}"#.into())
            }
            (Tool::Ufw, "status") if self.missing => Err(Issue::Unreadable),
            (Tool::Ufw, "status") => {
                let live = if self.live && self.v4 && !self.partial {
                    "[ 1] 8221:8222/tcp ALLOW IN Anywhere\n"
                } else {
                    ""
                };
                Ok(if self.live {
                    format!("Status: active\n{live}")
                } else {
                    "Status: inactive\n".into()
                })
            }
            _ => panic!("unexpected query"),
        }
    }
}

impl Control for Fake {
    fn change(&mut self, command: &Command) -> Result<()> {
        self.writes += 1;
        assert_eq!(command.tool(), Tool::Ufw);
        match command.arguments()[0].as_str() {
            "--force" => {
                assert!(command.arguments() == ["--force", "enable"]);
                self.live = true;
                self.enabled = true;
            }
            "disable" => {
                self.live = false;
                self.enabled = false;
            }
            "allow" | "delete" => {
                let expected = [
                    "allow",
                    "in",
                    "proto",
                    "tcp",
                    "from",
                    "0.0.0.0/0",
                    "to",
                    "any",
                    "port",
                    "8221:8222",
                ];
                let remove = command.arguments()[0] == "delete";
                assert!(command.arguments()[usize::from(remove)..] == expected);
                self.v4 = !remove;
            }
            _ => panic!("unexpected mutation"),
        }
        if self.unexpected {
            self.remote = true;
            return Err(Issue::Failed);
        }
        if self.rollback {
            self.live = false
        }
        Ok(())
    }
}

fn setup() -> (SocketWorkspace, Directory, Fake) {
    let ws = SocketWorkspace::new().unwrap();
    let state = Directory::open(ws.path(), niridesk_fs::effective_uid()).unwrap();
    (
        ws,
        state,
        Fake {
            actor: 1001,
            ..Default::default()
        },
    )
}

fn ticket(io: &mut Fake, action: Action) -> Request {
    let managers = firewall::managers(io).unwrap();
    let before = Inspection::read(io, managers).unwrap();
    Request::new(io.actor, action, &before.revision).unwrap()
}
fn rule(add: bool) -> Action {
    Action::Ufw {
        v6: false,
        allow: true,
        add,
        insert: None,
        port: Port::parse("8221-8222/tcp").unwrap(),
    }
}

#[test]
fn service_requests_recheck_the_exact_policy_and_runtime_after_authorization() {
    let (_, _, mut io) = setup();
    let before = firewall::managers(&mut io).unwrap();
    let review = Inspection::read(&mut io, before).unwrap();
    let version = &review.revision;
    assert!(verify_service_policy(&mut io, "ufw.service", version, false).is_ok());
    assert!(verify_service_policy(&mut io, "ufw.service", version, true).is_err());
    assert!(verify_service_policy(&mut io, "firewalld.service", version, false).is_err());
    io.remote = true;
    assert!(verify_service_policy(&mut io, "ufw.service", version, false).is_err());
    io.remote = false;
    io.v4 = true;
    assert_eq!(
        verify_service_policy(&mut io, "ufw.service", version, false),
        Err(Issue::Stale)
    );
    io.v4 = false;
    io.live = true;
    assert!(verify_service_policy(&mut io, "ufw.service", version, false).is_err());
    assert_eq!(io.writes, 0);
}

#[test]
fn confirmed_status_rules_inverse_and_replay_share_one_lock() {
    let (_ws, state, mut io) = setup();
    for (i, action) in [
        Action::EnableUfw(true),
        rule(true),
        rule(false),
        Action::EnableUfw(false),
    ]
    .into_iter()
    .enumerate()
    {
        let request = ticket(&mut io, action);
        assert_eq!(
            commit(&state, &request, &mut io).unwrap(),
            request.receipt()
        );
        assert!(commit(&state, &request, &mut io).is_err());
        assert_eq!(io.writes, i + 1);
    }
    assert!(!io.v4 && !io.live && !io.enabled);
}

#[test]
fn mismatched_actor_runtime_versions_remote_or_second_manager_never_dispatch() {
    for case in 0..7 {
        let (_ws, state, mut io) = setup();
        let request = ticket(&mut io, Action::EnableUfw(true));
        match case {
            0 => io.actor = 1002,
            1 => io.remote = true,
            2 => io.other = true,
            3 => io.missing = true,
            4 => io.live = true,
            5 => io.drift = true,
            _ => io.v4 = true,
        }
        assert!(commit(&state, &request, &mut io).is_err());
        assert_eq!(io.writes, 0);
    }
}

#[test]
fn unknown_results_are_observed_once_and_never_replayed() {
    for case in 0..3 {
        let (_ws, state, mut io) = setup();
        io.enabled = true;
        io.live = true;
        let request = ticket(&mut io, rule(true));
        match case {
            0 => io.rollback = true,
            1 => io.partial = true,
            _ => io.unexpected = true,
        }
        assert_eq!(
            commit(&state, &request, &mut io).unwrap_err().kind(),
            ErrorKind::Other
        );
        assert!(commit(&state, &request, &mut io).is_err());
        assert_eq!(io.writes, 1);
    }
}
