//! Capture an inventory per local engine and compare each selected instance
//! immediately before mutation and after a command or log read. No named lookup,
//! automatic retry of mutations, privileged fallback or unverified success.

use super::super::common::{MAX_CONTAINER_LOG_TAIL_LINES, PROBE_TIMEOUT};
use super::{
    ContainerAction as Action, ContainerInventory, ContainerIssue as Issue,
    ContainerRuntime as Runtime, ContainerTarget, LiveContainerInfo, LiveContainersReport, logs,
    parse,
    transport::{Call, Cli, Engine},
    verify::{self, Instance},
};

async fn list(engine: &impl Engine) -> Result<Vec<LiveContainerInfo>, Issue> {
    let output = engine.run(Call::List).await?;
    parse::inventory(engine.source().runtime(), &output.stdout)
}

struct Found {
    rows: Vec<LiveContainerInfo>,
    targets: Vec<ContainerTarget>,
    warning: Option<Issue>,
}

async fn candidates(engine: &impl Engine) -> Result<Found, Issue> {
    let rows = list(engine).await?;
    let mut found = Found {
        rows,
        targets: Vec::new(),
        warning: None,
    };
    if found.rows.is_empty() {
        return Ok(found);
    }
    let ids = match verify::ids(engine.source().runtime(), &found.rows) {
        Ok(ids) => ids,
        Err(e) => {
            found.warning = Some(e);
            return Ok(found);
        }
    };
    // One bounded inspect per engine, not a subprocess per row. Keep a
    // read-only list if inspection is unsupported or an object disappeared.
    let inspected = engine
        .run(Call::Inspect(&ids))
        .await
        .and_then(|out| verify::inspections(&out.stdout, &ids));
    let mut inspected = match inspected {
        Ok(map) => map,
        Err(e) => {
            found.warning = Some(e);
            return Ok(found);
        }
    };
    for row in &found.rows {
        match inspected.remove(&row.id) {
            Some(Ok(instance)) if instance.matches(row) => found.targets.push(ContainerTarget {
                source: engine.source().clone(),
                origin: None,
                instance,
            }),
            Some(Err(reason)) => found.warning = Some(reason),
            _ => found.warning = Some(Issue::Changed),
        }
    }
    Ok(found)
}

async fn inventory(runtime: Runtime) -> Result<Found, Issue> {
    tokio::time::timeout(PROBE_TIMEOUT, async {
        let cli = Cli::open(runtime).await?;
        let start = niridesk_config::container_cpu::InventoryStart::now();
        let mut found = candidates(&cli).await?;
        // A missing kernel witness disables scheduling only. Lifecycle and
        // logs have their own engine-side verification and stay independent.
        for target in &mut found.targets {
            if target.permits(Action::Stop) {
                target.origin = start.capture(target.instance.pid);
            }
        }
        Ok(found)
    })
    .await
    .map_err(|_| Issue::TimedOut)?
}

fn combine(docker: Result<Found, Issue>, podman: Result<Found, Issue>) -> ContainerInventory {
    let mut combined = ContainerInventory::default();
    for (runtime, found) in [(Runtime::Docker, docker), (Runtime::Podman, podman)] {
        let available = found.is_ok();
        let issue = match found {
            Ok(part) => {
                combined.report.containers.extend(part.rows);
                for entry in part.targets {
                    combined
                        .targets
                        .insert((runtime, entry.instance.id.clone()), entry);
                }
                part.warning
            }
            Err(e) => Some(e),
        };
        if let Some(err) = issue {
            combined.issues.insert(runtime, err);
        }
        let installed = issue != Some(Issue::Missing);
        let message = issue
            .filter(|e| *e != Issue::Missing)
            .map(|e| e.to_string());
        match runtime {
            Runtime::Docker => {
                combined.report.docker_installed = installed;
                combined.report.docker_daemon_reachable = available;
                combined.report.docker_error = message;
            }
            Runtime::Podman => {
                combined.report.podman_installed = installed;
                combined.report.podman_reachable = available;
                combined.report.podman_error = message;
            }
        }
    }
    combined.report.containers.sort_by_cached_key(|row| {
        (
            row.state,
            row.runtime,
            row.name.to_lowercase(),
            row.id.clone(),
        )
    });
    combined
}

pub async fn probe_container_inventory() -> ContainerInventory {
    let (docker, podman) = tokio::join!(inventory(Runtime::Docker), inventory(Runtime::Podman));
    combine(docker, podman)
}

pub async fn probe_live_containers() -> LiveContainersReport {
    probe_container_inventory().await.report
}

async fn inspect(engine: &impl Engine, id: &str) -> Result<Instance, Issue> {
    let ids = [id.to_owned()];
    let out = engine.run(Call::Inspect(&ids)).await?;
    verify::inspections(&out.stdout, &ids)?
        .remove(id)
        .ok_or(Issue::Changed)?
}

async fn check(engine: &impl Engine, target: &ContainerTarget) -> Result<(), Issue> {
    if engine.source() != &target.source {
        return Err(Issue::Changed);
    }
    let rows = list(engine).await?;
    verify::ids(engine.source().runtime(), &rows)?;
    if !rows.iter().any(|row| target.instance.matches(row))
        || inspect(engine, &target.instance.id).await? != target.instance
    {
        return Err(Issue::Changed);
    }
    Ok(())
}

async fn transition(
    engine: &impl Engine,
    target: &ContainerTarget,
    action: Action,
) -> Result<(), Issue> {
    if !target.permits(action) {
        return Err(Issue::NotAllowed);
    }
    check(engine, target).await?;
    let id = &target.instance.id;
    // A non-zero or timed-out command can still affect the daemon. Read back
    // even on error and never retry a start, stop or restart automatically.
    let result = engine.run(Call::Change(id, action)).await;
    let actual = inspect(engine, id).await;
    match (result, actual) {
        (Ok(_), Ok(after)) if target.instance.confirmed(action, &after) => Ok(()),
        (Err(e), Ok(after)) if after == target.instance => Err(e),
        _ => Err(Issue::Unconfirmed),
    }
}

pub async fn control_container(target: &ContainerTarget, action: Action) -> Result<(), Issue> {
    let engine = Cli::open(target.source.runtime()).await?;
    transition(&engine, target, action).await
}

async fn tail(
    engine: &impl Engine,
    target: &ContainerTarget,
    requested: usize,
) -> Result<String, Issue> {
    check(engine, target).await?;
    let count = requested.clamp(1, MAX_CONTAINER_LOG_TAIL_LINES);
    let id = &target.instance.id;
    let output = engine.run(Call::Logs(id, count)).await?;
    if inspect(engine, id).await? != target.instance {
        return Err(Issue::Changed);
    }
    logs::merge(output, count)
}

pub async fn read_container_logs(
    target: &ContainerTarget,
    tail_lines: usize,
) -> Result<String, Issue> {
    let engine = Cli::open(target.source.runtime()).await?;
    tail(&engine, target, tail_lines).await
}

#[cfg(test)]
mod tests;
