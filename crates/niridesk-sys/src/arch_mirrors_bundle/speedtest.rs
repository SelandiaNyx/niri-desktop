//! Bounded `curl` mirror latency benchmarking (`HEAD` probes with strict protocol pinning).
//!
//! Safety invariant: always passes `-q --disable --proto =http,https --proto-redir =http,https`
//! with timeouts and capped stdout/stderr.

use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::system_ops::command_in_path;
use super::mirrorlist::{
    ArchMirrorEntry, MirrorProbeOutcome, MirrorProbeStatus, build_mirror_probe_urls,
};
use super::{MIRROR_MAX_CONCURRENCY, MIRROR_PROBE_TIMEOUT_SECS, MIRROR_SUBPROCESS_GUARD_TIMEOUT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]

enum CurlProbeResult {
    Ok { rtt_ms: u64 },
    HttpError,
    Timeout,
    Unreachable,
}

pub(crate) fn parse_curl_time_total_ms(stdout: &str, elapsed: Duration) -> u64 {
    if let Ok(secs) = stdout.trim().parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        return (secs * 1000.0).round().max(1.0) as u64;
    }
    (elapsed.as_millis() as u64).max(1)
}

async fn run_curl_head_probe(url: &str) -> (CurlProbeResult, Option<String>) {
    let start = Instant::now();
    let mut cmd = Command::new("curl");
    // `-q` MUST be the very first argument so `~/.curlrc` cannot inject proxy/trace/insecure options.
    // Restrict both initial requests and `-L` redirects strictly to HTTP/HTTPS (blocks `file://`, etc.).
    cmd.args([
        "-q",
        "--disable",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "-fsSLI",
        "--max-time",
        &MIRROR_PROBE_TIMEOUT_SECS.to_string(),
        "-o",
        "/dev/null",
        "-w",
        "%{time_total}",
        "--",
        url,
    ])
    .env("LC_ALL", "C")
    .stdin(Stdio::null())
    .kill_on_drop(true);

    let out = match tokio::time::timeout(MIRROR_SUBPROCESS_GUARD_TIMEOUT, cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return (CurlProbeResult::Unreachable, Some(e.to_string())),
        Err(_) => return (CurlProbeResult::Timeout, Some("probe timeout".into())),
    };

    if out.status.success() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let rtt_ms = parse_curl_time_total_ms(&stdout, start.elapsed());
        return (CurlProbeResult::Ok { rtt_ms }, None);
    }

    let code = out.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let detail = if stderr.is_empty() {
        Some(format!("curl exit {code}"))
    } else {
        Some(stderr)
    };

    match code {
        28 => (CurlProbeResult::Timeout, detail),
        22 => (CurlProbeResult::HttpError, detail),
        _ => (CurlProbeResult::Unreachable, detail),
    }
}

/// Probe live HTTP/HTTPS RTT of a single Arch mirror using `curl -fsSLI --max-time 3`
/// against `<base>/core/os/x86_64/core.db` with HTTP-error fallback to mirror root.
///
/// Never fails on offline machines — cleanly classifies unreachable or timed-out mirrors.
pub async fn probe_mirror_latency(mirror_url: &str) -> MirrorProbeOutcome {
    let Ok((primary_url, root_url)) = build_mirror_probe_urls(mirror_url) else {
        return MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Unreachable,
            used_root_fallback: false,
            detail: Some("invalid mirror URL".into()),
        };
    };

    if !command_in_path("curl") {
        return MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Unreachable,
            used_root_fallback: false,
            detail: Some("curl binary unavailable".into()),
        };
    }

    let (primary_res, primary_detail) = run_curl_head_probe(&primary_url).await;
    match primary_res {
        CurlProbeResult::Ok { rtt_ms } => MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: Some(rtt_ms),
            status: MirrorProbeStatus::Reachable,
            used_root_fallback: false,
            detail: None,
        },
        // Only try mirror root when the host actually responded with an HTTP error (e.g. 404 on core.db).
        // DNS / TCP / timeout failures fail fast without doubling offline wait time.
        CurlProbeResult::HttpError if root_url != primary_url => {
            let (root_res, root_detail) = run_curl_head_probe(&root_url).await;
            match root_res {
                CurlProbeResult::Ok { rtt_ms } => MirrorProbeOutcome {
                    url: mirror_url.to_string(),
                    rtt_ms: Some(rtt_ms),
                    status: MirrorProbeStatus::Reachable,
                    used_root_fallback: true,
                    detail: None,
                },
                CurlProbeResult::Timeout => MirrorProbeOutcome {
                    url: mirror_url.to_string(),
                    rtt_ms: None,
                    status: MirrorProbeStatus::Timeout,
                    used_root_fallback: true,
                    detail: root_detail,
                },
                CurlProbeResult::HttpError | CurlProbeResult::Unreachable => MirrorProbeOutcome {
                    url: mirror_url.to_string(),
                    rtt_ms: None,
                    status: MirrorProbeStatus::Unreachable,
                    used_root_fallback: true,
                    detail: root_detail.or(primary_detail),
                },
            }
        }
        CurlProbeResult::Timeout => MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Timeout,
            used_root_fallback: false,
            detail: primary_detail,
        },
        CurlProbeResult::HttpError | CurlProbeResult::Unreachable => MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Unreachable,
            used_root_fallback: false,
            detail: primary_detail,
        },
    }
}

/// Concurrently benchmark all `entries` with a bounded semaphore (`8` parallel `curl` probes).
pub async fn benchmark_mirrors(entries: &[ArchMirrorEntry]) -> Vec<ArchMirrorEntry> {
    let mut updated = entries.to_vec();
    if updated.is_empty() {
        return updated;
    }

    let sem = Arc::new(Semaphore::new(MIRROR_MAX_CONCURRENCY));
    let mut set = JoinSet::new();

    for (idx, entry) in updated.iter().enumerate() {
        let permit_sem = Arc::clone(&sem);
        let url = entry.url.clone();
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await;
            let outcome = probe_mirror_latency(&url).await;
            (idx, outcome)
        });
    }

    while let Some(joined) = set.join_next().await {
        if let Ok((idx, outcome)) = joined
            && let Some(slot) = updated.get_mut(idx)
        {
            slot.rtt_ms = outcome.rtt_ms;
            slot.probe_status = outcome.status;
            slot.probe_detail = outcome.detail;
        }
    }

    updated
}
