//! Explicit, direct HTTPS HEAD checks of one visible page of active mirrors.
//! A response from a site root, a redirect or an HTTP error is never taken
//! as evidence about a repository. No data is downloaded or installed.
//! This checks response time only, not package authenticity or freshness.

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use crate::http_client::{direct_https_builder, validate_http_url_scheme};
use futures_util::{StreamExt, stream};
use reqwest::{StatusCode, Url};

use super::{MirrorProbeStatus, MirrorWorkspace};
use crate::system_ops::SystemOpsError;

pub const MIRROR_PAGE_SIZE: usize = 12;
const CONCURRENCY: usize = 4;
const DEADLINE: Duration = Duration::from_secs(3);

// Use a positive IPv6 global-unicast range. Exclude non-routable, local,
// translation, transition, documentation and benchmark ranges. Never fall
// back to the system resolver after classifying its answers.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            !ip.is_private()
                && !ip.is_link_local()
                && !ip.is_loopback()
                && !ip.is_documentation()
                && !matches!(
                    octets,
                    [0 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18 | 19, ..]
                )
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0x0000..=0x01ff | 0x0db8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

fn resolved(addrs: impl IntoIterator<Item = SocketAddr>) -> Option<Vec<SocketAddr>> {
    let mut out = Vec::new();
    for addr in addrs {
        if out.len() >= 32 || addr.port() != 443 || !public(addr.ip()) {
            return None;
        }
        out.push(addr);
    }
    (!out.is_empty()).then_some(out)
}

fn usable(status: StatusCode, size: Option<u64>) -> bool {
    status == StatusCode::OK && size != Some(0)
}

async fn request(url: Url) -> Option<()> {
    let host = url.host_str()?;
    // Absolute DNS names cannot be redirected through a DNS search suffix.
    let absolute = format!("{host}.");
    let addresses = resolved(
        tokio::net::lookup_host((absolute.as_str(), 443))
            .await
            .ok()?,
    )?;
    // A dedicated client keeps DNS pins, proxy policy and TLS identity in
    // sync. Redirect following could otherwise cross the checked boundary.
    let client = direct_https_builder(DEADLINE)
        .no_proxy()
        .resolve_to_addrs(host, &addresses)
        .build()
        .ok()?;
    let response = client.head(url).send().await.ok()?;
    let size = response
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    usable(response.status(), size).then_some(())
}

fn endpoint(template: &str, repository: &str) -> Option<Url> {
    // Only x86_64 Arch hosts and Architecture = auto/x86_64 can reach here.
    let base = template
        .replace("$repo", repository)
        .replace("$arch", "x86_64");
    let url = validate_http_url_scheme(
        &format!("{}/{repository}.db", base.trim_end_matches('/')),
        true,
    )
    .ok()?;
    (url.scheme() == "https"
        && url.domain().is_some()
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

impl MirrorWorkspace {
    /// Called after the user explicitly requests a check. The UI selects a
    /// page number only, never the server, repository or HTTP method.
    pub async fn benchmark(self, page: usize) -> Result<Self, SystemOpsError> {
        if !self.installed() {
            return Err(SystemOpsError::PermissionDenied(
                "untrusted mirror location".into(),
            ));
        }
        self.benchmark_with(page, request).await
    }

    pub(super) async fn benchmark_with<F, Fut>(
        mut self,
        page: usize,
        operation: F,
    ) -> Result<Self, SystemOpsError>
    where
        F: Fn(Url) -> Fut,
        Fut: Future<Output = Option<()>>,
    {
        let invalid = || SystemOpsError::Validation("mirror-check-unavailable".into());
        if self.dirty() {
            return Err(invalid());
        }
        self.verify()?;
        let repository = self.repositories().first().ok_or_else(invalid)?;
        let start = page.checked_mul(MIRROR_PAGE_SIZE).ok_or_else(invalid)?;
        let rows = self
            .entries
            .get(start..)
            .ok_or_else(invalid)?
            .iter()
            .take(MIRROR_PAGE_SIZE)
            .enumerate()
            .filter(|(_, row)| row.enabled && row.url.starts_with("https://"));
        // One physical endpoint is checked at most once per request. Distinct
        // rows still keep their identity, position and exact original bytes.
        let mut items = Vec::<(Vec<usize>, Url)>::new();
        for (i, row) in rows {
            let url = endpoint(&row.url, repository).ok_or_else(invalid)?;
            if let Some((indices, _)) = items.iter_mut().find(|(_, target)| target == &url) {
                indices.push(start + i);
            } else {
                items.push((vec![start + i], url));
            }
        }
        if items.is_empty() {
            return Err(invalid());
        }
        // At most three batches. Time spent waiting for DNS, TLS and
        // response headers shares one deadline. A delayed OS resolver may
        // finish later, but it cannot start a request after cancellation.
        let results = stream::iter(items)
            .map(|(pos, url)| {
                let future = operation(url);
                async move {
                    let now = Instant::now();
                    let (status, ms) = match tokio::time::timeout(DEADLINE, future).await {
                        Ok(Some(())) => (
                            MirrorProbeStatus::Reachable,
                            Some(now.elapsed().as_millis() as u64),
                        ),
                        Ok(None) => (MirrorProbeStatus::Unreachable, None),
                        Err(_) => (MirrorProbeStatus::Timeout, None),
                    };
                    (pos, status, ms)
                }
            })
            .buffer_unordered(CONCURRENCY)
            .collect::<Vec<_>>()
            .await;
        self.verify()?;
        for (indices, status, ms) in results {
            for pos in indices {
                let entry = &mut self.entries[pos];
                entry.probe_status = status;
                entry.rtt_ms = ms;
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn database_target_never_falls_back_or_follows_redirects() {
        let url = endpoint("https://cdn.example/Case/$repo/os/$arch/", "core-testing").unwrap();
        assert_eq!(
            url.as_str(),
            "https://cdn.example/Case/core-testing/os/x86_64/core-testing.db"
        );
        assert!(endpoint("http://host.example/$repo/os/$arch", "extra").is_none());
        for status in [
            StatusCode::PARTIAL_CONTENT,
            StatusCode::FOUND,
            StatusCode::NOT_FOUND,
            StatusCode::FORBIDDEN,
        ] {
            assert!(!usable(status, None));
        }
        assert!(usable(StatusCode::OK, None));
        assert!(!usable(StatusCode::OK, Some(0)));
    }
    #[test]
    fn mixed_or_non_public_answers_are_inert() {
        let valid: SocketAddr = "9.9.9.9:443".parse().unwrap();
        for addr in [
            "127.0.0.1:443",
            "0.0.0.0:443",
            "100.70.2.1:443",
            "172.19.20.3:443",
            "169.254.169.254:443",
            "192.168.1.2:443",
            "198.19.1.1:443",
            "8.8.8.8:80",
            "[::1]:443",
            "[fc00::1]:443",
            "[::ffff:10.0.0.1]:443",
            "[2001:db8::1]:443",
            "[2002:7f00:1::]:443",
            "[3fff:1::1]:443",
            "[fe80::1]:443",
        ] {
            assert!(resolved([valid, addr.parse().unwrap()]).is_none(), "{addr}");
        }
        assert!(resolved([]).is_none());
        assert!(resolved([valid; 33]).is_none());
        assert!(resolved([valid, "[2606:4700:4700::1111]:443".parse().unwrap()]).is_some());
    }
}
