//! Bounded pure-Rust `reqwest` + `rustls` mirror latency benchmarking (`HEAD` probes with strict
//! protocol pinning).
//!
//! Safety invariant: validates initial URLs and every HTTP redirect strictly to `http`/`https`
//! with explicit connect/request timeouts and zero `~/.curlrc` exposure.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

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

async fn run_curl_head_probe(url: &str) -> (CurlProbeResult, Option<String>) {
    let parsed = match crate::http_client::validate_http_url_scheme(url, false) {
        Ok(u) => u,
        Err(e) => return (CurlProbeResult::Unreachable, Some(crate::http_client::sanitize_single_line(&e, 256))),
    };
    let timeout = Duration::from_secs(MIRROR_PROBE_TIMEOUT_SECS);
    let client = match crate::http_client::build_http_client(false, timeout, Some(timeout)) {
        Ok(c) => c,
        Err(e) => {
            return (
                CurlProbeResult::Unreachable,
                Some(crate::http_client::sanitize_single_line(&e.to_string(), 256)),
            );
        }
    };

    let start = Instant::now();
    let res = tokio::time::timeout(MIRROR_SUBPROCESS_GUARD_TIMEOUT, client.head(parsed).send()).await;
    let resp = match res {
        Ok(Ok(r)) => r,
        Ok(Err(e)) if e.is_timeout() => {
            return (CurlProbeResult::Timeout, Some("probe timeout".into()));
        }
        Ok(Err(e)) => {
            return (
                CurlProbeResult::Unreachable,
                Some(crate::http_client::sanitize_single_line(&e.to_string(), 256)),
            );
        }
        Err(_) => return (CurlProbeResult::Timeout, Some("probe timeout".into())),
    };

    if resp.status().is_success() {
        let rtt_ms = (start.elapsed().as_millis() as u64).max(1);
        return (CurlProbeResult::Ok { rtt_ms }, None);
    }
    (
        CurlProbeResult::HttpError,
        Some(format!("HTTP {}", resp.status().as_u16())),
    )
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
