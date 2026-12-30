//! Simulated local engines with scripted answers. These enforce the exact
//! order and arguments of state reads and mutations, without running a CLI
//! or connecting to any host socket. An unexpected call fails the test.

use super::super::transport::{Output, Source};
use super::*;
use std::collections::VecDeque;
use std::sync::Mutex;

const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const IMAGE: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
const ZERO: &str = "0001-01-01T00:00:00Z";
const FIRST: &str = "2026-02-10T07:00:00.000000000Z";
const SECOND: &str = "2026-02-10T07:01:00.000000000Z";

#[derive(Debug, Eq, PartialEq)]
enum Step {
    List,
    Inspect,
    Change(Action),
    Logs(usize),
}
type Answer = Result<Output, Issue>;

struct Script {
    source: Source,
    queue: Mutex<VecDeque<(Step, Answer)>>,
}

impl Script {
    fn new(runtime: Runtime, actions: Vec<(Step, Answer)>) -> Self {
        Self {
            source: Source::fixture(runtime, 1),
            queue: Mutex::new(actions.into()),
        }
    }
    fn done(&self) {
        assert!(
            self.queue.lock().unwrap().is_empty(),
            "missing readback or operation"
        );
    }
}

impl Engine for Script {
    fn source(&self) -> &Source {
        &self.source
    }
    async fn run(&self, op: Call<'_>) -> Answer {
        let step = match op {
            Call::List => Step::List,
            Call::Inspect(ids) => {
                assert_eq!(ids, [ID]);
                Step::Inspect
            }
            Call::Change(id, action) => {
                assert_eq!(id, ID);
                Step::Change(action)
            }
            Call::Logs(id, count) => {
                assert_eq!(id, ID);
                Step::Logs(count)
            }
        };
        let (expected, response) = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected CLI call");
        assert_eq!(step, expected);
        response
    }
}

fn ok(text: impl Into<String>) -> Answer {
    Ok(Output {
        stdout: text.into(),
        stderr: String::new(),
    })
}

fn ps(runtime: Runtime, status: &str) -> String {
    match runtime {
        Runtime::Docker => format!(r#"{{"ID":"{ID}","Names":"demo","State":"{status}"}}"#),
        Runtime::Podman => format!(r#"[{{"Id":"{ID}","Names":["demo"],"State":"{status}"}}]"#),
    }
}

fn inspected(status: &str, stamp: &str) -> String {
    let active = matches!(status, "running" | "paused");
    let start = if active { stamp } else { FIRST };
    let finish = if active { ZERO } else { stamp };
    let pid = if active { 57 } else { 0 };
    let paused = status == "paused";
    format!(
        "{ID}\t/demo\tsha256:{IMAGE}\t\"{FIRST}\"\t{status}\t\"{start}\"\t\"{finish}\"\t{pid}\t{active}\t{paused}\n"
    )
}

fn initial(runtime: Runtime, status: &str) -> Vec<(Step, Answer)> {
    vec![
        (Step::List, ok(ps(runtime, status))),
        (Step::Inspect, ok(inspected(status, FIRST))),
    ]
}

async fn selected(runtime: Runtime, status: &str) -> ContainerTarget {
    let script = Script::new(runtime, initial(runtime, status));
    let mut found = candidates(&script).await.unwrap();
    script.done();
    assert_eq!(found.warning, None);
    found.targets.pop().unwrap()
}

#[tokio::test]
async fn independent_engines_may_have_identical_names_and_ids() {
    let d = Script::new(Runtime::Docker, initial(Runtime::Docker, "running"));
    let p = Script::new(Runtime::Podman, initial(Runtime::Podman, "running"));
    let view = combine(candidates(&d).await, candidates(&p).await);
    let rows = &view.report().containers;
    assert_eq!(rows.len(), 2);
    let docker = view.target(&rows[0]).unwrap();
    let podman = view.target(&rows[1]).unwrap();
    assert_ne!(docker.scope(), podman.scope());
    assert_eq!(
        transition(&p, docker, Action::Stop).await,
        Err(Issue::Changed)
    );
    let mut replaced = Script::new(Runtime::Docker, vec![]);
    replaced.source = Source::fixture(Runtime::Docker, 2);
    assert_eq!(
        transition(&replaced, docker, Action::Stop).await,
        Err(Issue::Changed)
    );
    let mut stale = rows[0].clone();
    stale.name = "replacement".into();
    assert!(view.target(&stale).is_none());
    d.done();
    p.done();
}

#[tokio::test]
async fn each_action_requires_a_new_inspected_state_on_the_same_instance() {
    for runtime in [Runtime::Docker, Runtime::Podman] {
        for (from, action, to) in [
            ("exited", Action::Start, "running"),
            ("running", Action::Stop, "exited"),
            ("running", Action::Restart, "running"),
        ] {
            let target = selected(runtime, from).await;
            let mut plan = initial(runtime, from);
            plan.push((Step::Change(action), ok(ID)));
            plan.push((Step::Inspect, ok(inspected(to, SECOND))));
            let engine = Script::new(runtime, plan);
            assert_eq!(transition(&engine, &target, action).await, Ok(()));
            engine.done();
        }
    }
}

#[tokio::test]
async fn renewed_started_at_or_renamed_target_blocks_old_confirmations() {
    let runtime = Runtime::Docker;
    let target = selected(runtime, "running").await;
    for observed in [
        inspected("running", SECOND),
        inspected("running", FIRST).replace("demo", "reused"),
        inspected("running", FIRST).replace(IMAGE, ID),
        inspected("paused", FIRST),
    ] {
        let engine = Script::new(
            runtime,
            vec![
                (Step::List, ok(ps(runtime, "running"))),
                (Step::Inspect, ok(observed)),
            ],
        );
        assert_eq!(
            transition(&engine, &target, Action::Stop).await,
            Err(Issue::Changed)
        );
        engine.done();
    }
    let vanished = Script::new(runtime, vec![(Step::List, ok(""))]);
    assert_eq!(
        transition(&vanished, &target, Action::Stop).await,
        Err(Issue::Changed)
    );
}

#[tokio::test]
async fn success_exit_is_insufficient_and_transport_errors_are_never_retried() {
    let runtime = Runtime::Podman;
    let target = selected(runtime, "running").await;
    for (change, after, expected) in [
        (ok(ID), ok(inspected("running", FIRST)), Issue::Unconfirmed),
        (
            ok(ID),
            ok(inspected("running", SECOND).replace("demo", "replaced")),
            Issue::Unconfirmed,
        ),
        (ok(ID), Err(Issue::TimedOut), Issue::Unconfirmed),
        (
            Err(Issue::TimedOut),
            ok(inspected("running", SECOND)),
            Issue::Unconfirmed,
        ),
        (
            Err(Issue::PermissionDenied),
            ok(inspected("running", FIRST)),
            Issue::PermissionDenied,
        ),
    ] {
        let mut plan = initial(runtime, "running");
        plan.push((Step::Change(Action::Restart), change));
        plan.push((Step::Inspect, after));
        let engine = Script::new(runtime, plan);
        assert_eq!(
            transition(&engine, &target, Action::Restart).await,
            Err(expected)
        );
        engine.done();
    }
}

#[tokio::test]
async fn transitional_states_are_not_implicitly_startable() {
    for state in ["paused", "removing", "restarting", "dead", "unknown"] {
        let target = selected(Runtime::Docker, state).await;
        let denied = Script::new(Runtime::Docker, vec![]);
        for action in [Action::Start, Action::Restart, Action::Stop] {
            assert_eq!(
                transition(&denied, &target, action).await,
                Err(Issue::NotAllowed)
            );
        }
    }
}

#[tokio::test]
async fn missing_invalid_and_short_ids_leave_other_runtime_usable() {
    let missing = combine(Err(Issue::Missing), Err(Issue::Offline));
    assert!(!missing.report().docker_installed);
    assert!(!missing.report().podman_reachable);
    assert_eq!(missing.issue(Runtime::Podman), Some(Issue::Offline));

    let raw = ps(Runtime::Docker, "running");
    let second = raw.replace(ID, &"a".repeat(64));
    for ambiguous in [
        raw.replace(ID, &ID[..12]),
        format!("{raw}\n{raw}"),
        format!("{raw}\n{second}"),
        format!("{raw}\n{}", second.replace("demo", ID)),
    ] {
        let defective = Script::new(Runtime::Docker, vec![(Step::List, ok(ambiguous))]);
        let valid = Script::new(Runtime::Podman, initial(Runtime::Podman, "running"));
        let view = combine(candidates(&defective).await, candidates(&valid).await);
        assert_eq!(view.issue(Runtime::Docker), Some(Issue::Ambiguous));
        assert_eq!(view.issue(Runtime::Podman), None);
        for row in &view.report().containers {
            assert_eq!(view.target(row).is_some(), row.runtime == Runtime::Podman);
        }
        valid.done();
        defective.done();
    }
}

#[tokio::test]
async fn readback_drops_logs_when_the_instance_has_changed() {
    let runtime = Runtime::Docker;
    let target = selected(runtime, "running").await;
    for stamp in [FIRST, SECOND] {
        let mut plan = initial(runtime, "running");
        plan.push((
            Step::Logs(MAX_CONTAINER_LOG_TAIL_LINES),
            Ok(Output {
                stdout: format!("{SECOND} stdout\n"),
                stderr: format!("diagnostic text\n{FIRST} stderr\n"),
            }),
        ));
        plan.push((Step::Inspect, ok(inspected("running", stamp))));
        let engine = Script::new(runtime, plan);
        let expected = if stamp == FIRST {
            Ok("stderr\nstdout".to_string())
        } else {
            Err(Issue::Changed)
        };
        assert_eq!(tail(&engine, &target, usize::MAX).await, expected);
        engine.done();
    }
}

#[test]
fn an_unsupported_record_only_quarantines_its_own_known_id() {
    let second = "e".repeat(64);
    let ids = [ID.to_string(), second.clone()];
    let good = inspected("running", FIRST);
    let bad = good.replace(ID, &second).replace(IMAGE, "invalid");
    let map = verify::inspections(&format!("{good}{bad}"), &ids).unwrap();
    assert!(map[ID].is_ok());
    assert_eq!(map[&second], Err(Issue::Malformed));
    assert_eq!(
        verify::inspections(&format!("{good}{good}"), &ids),
        Err(Issue::Ambiguous)
    );
    assert_eq!(verify::inspections(&good, &ids), Err(Issue::Changed));
}

#[tokio::test]
async fn scheduling_never_reuses_an_unwitnessed_running_row_or_opens_the_engine() {
    use super::super::scheduling::{Issue, Review};
    for runtime in [Runtime::Docker, Runtime::Podman] {
        let running = selected(runtime, "running").await;
        assert_eq!(
            Review::inspect(&running).await.err(),
            Some(Issue::Unsupported)
        );
        let paused = selected(runtime, "paused").await;
        assert_eq!(Review::inspect(&paused).await.err(), Some(Issue::Denied));
    }
}
