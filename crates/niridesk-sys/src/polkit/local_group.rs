//! Run a non-privileged tool whose children share its temporary directory.
//! Drain both pipes before reaping the leader. While it is unreaped, its
//! process group cannot be reused. Never apply this to a Polkit transaction.

use super::{Output, Stdio, TokioCommand, io, try_read_async_stream};
use rustix::process::{Pid, Signal, kill_process_group};
use std::time::Duration;

struct Group(Option<Pid>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            // The leader is still our child. Timeout, capture failure and
            // cancellation must stop descendants before the stage is removed.
            let _ = kill_process_group(leader, Signal::KILL);
        }
    }
}

pub(crate) async fn run(
    mut cmd: TokioCommand,
    timeout: Duration,
    limit: usize,
) -> io::Result<Output> {
    let mut child = cmd
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    // Never pass 0 or 1 to killpg. Reserve the PID through pipe capture,
    // including the case where the main script exits before a grandchild.
    let leader = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .filter(|&id| id > 1)
        .and_then(Pid::from_raw)
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut group = Group(Some(leader));
    let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let stderr = child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let capture = async {
        let (stdout, stderr) = tokio::try_join!(
            try_read_async_stream(stdout, limit),
            try_read_async_stream(stderr, limit)
        )?;
        let status = child.wait().await;
        // No yield between reaping and disarming the guard. A numeric PID
        // can be reused immediately after wait, even on a very busy host.
        group.0 = None;
        Ok(Output {
            status: status?,
            stdout,
            stderr,
        })
    };
    let result = tokio::time::timeout(timeout, capture).await;
    drop(group);
    if child.id().is_some() {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    }
    result.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}
