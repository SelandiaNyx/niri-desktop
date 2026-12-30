//! One bounded NetworkManager reader for Shell. Startup fetches status
//! only. Opening the drawer reads cached APs. An active scan requires a
//! distinct explicit request. No credentials or connection control here.
//! A slow scan cannot block multimedia, display or power requests.

use niridesk_sys::{
    NetworkManagerClient, NetworkStatus, WifiAccessPoint, net_advanced::profiles::wifi::Radio,
};
use tokio::sync::{mpsc::UnboundedSender, watch};

use super::DbusBridge;
use crate::state::{UiEvent, WifiCache};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Request {
    revision: u64,
    // (request sequence, previously published radio sequence)
    scan: Option<(u64, u64)>,
}

#[derive(Default)]
struct Snapshot {
    status: Option<NetworkStatus>,
    access_points: Vec<WifiAccessPoint>,
    cache: WifiCache,
}

impl Snapshot {
    fn publish(self, scan: Option<bool>) -> UiEvent {
        UiEvent::NetworkUpdated {
            cache: if self.status.is_some() {
                self.cache
            } else {
                WifiCache::Unavailable
            },
            status: self.status,
            access_points: self.access_points,
            scan,
        }
    }
}

trait Source {
    type Radio;
    async fn scan(&self, observed: Self::Radio) -> bool;
    async fn read(&self, revision: u64) -> (Snapshot, Option<Self::Radio>);
}

struct System;

impl Source for System {
    type Radio = Radio;

    async fn scan(&self, observed: Radio) -> bool {
        // Only the radio from the last published cache may authorize this
        // request. Sys re-checks service and devices, and awaits LastScan.
        observed.scan().await.is_ok()
    }

    async fn read(&self, revision: u64) -> (Snapshot, Option<Radio>) {
        // The system bus itself might disappear or appear after startup.
        // Retry only on a new user request. Never retry a scan.
        let Ok(client) = NetworkManagerClient::connect_system().await else {
            return (Snapshot::default(), None);
        };
        if revision == 0 {
            let snapshot = Snapshot {
                status: client.status().await.ok(),
                cache: WifiCache::StatusOnly,
                ..Default::default()
            };
            return (snapshot, None);
        }
        let Ok(view) = client.wifi_catalog().await else {
            return (Snapshot::default(), None);
        };
        let scan_allowed = view.radio.enabled() && view.radio.restriction().is_none();
        let snapshot = Snapshot {
            status: Some(view.status),
            access_points: view
                .hotspots
                .iter()
                .take(6)
                .map(|ap| ap.summary().clone())
                .collect(),
            cache: if view.radio.count() == 0 {
                WifiCache::NoAdapter
            } else {
                WifiCache::Read {
                    revision,
                    partial: view.incomplete,
                    scan_allowed,
                }
            },
        };
        (snapshot, scan_allowed.then_some(view.radio))
    }
}

pub(in crate::backend) struct NetworkFeed {
    requests: watch::Sender<Request>,
    task: tokio::task::JoinHandle<()>,
}

impl NetworkFeed {
    pub(super) fn start(ui: UnboundedSender<UiEvent>) -> Self {
        let (requests, input) = watch::channel(Request::default());
        let task = tokio::spawn(serve(System, input, ui));
        Self { requests, task }
    }
}

impl Drop for NetworkFeed {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn request(tx: &watch::Sender<Request>, scan: Option<u64>) {
    tx.send_modify(|next| {
        next.revision = next.revision.wrapping_add(1);
        if let Some(observed) = scan {
            next.scan = Some((next.revision, observed));
        }
    });
}

async fn serve<S: Source>(
    client: S,
    mut input: watch::Receiver<Request>,
    ui: UnboundedSender<UiEvent>,
) {
    let mut observed: Option<(u64, S::Radio)> = None;
    let mut last_scan = None;
    let mut result = None;
    loop {
        let intent = *input.borrow_and_update();
        if last_scan != intent.scan
            && let Some((_, expected)) = intent.scan
        {
            last_scan = intent.scan;
            result = Some(match observed.take() {
                Some((published, radio)) if published == expected => client.scan(radio).await,
                _ => false,
            });
        }
        // The queue contains just the latest request. Retain scan completion
        // across newer passive reads, but never replay the scan itself.
        match input.has_changed() {
            Err(_) => return,
            Ok(true) => continue,
            Ok(false) => {}
        }
        let (sample, radio) = client.read(intent.revision).await;
        {
            // No await with a watch guard held. Discard superseded reads
            // before the single worker publishes its next UI event.
            let latest = input.borrow();
            if *latest != intent {
                continue;
            }
            observed = radio.map(|ticket| (intent.revision, ticket));
            if ui.send(sample.publish(result.take())).is_err() {
                return;
            }
        }
        if input.changed().await.is_err() {
            return;
        }
    }
}

impl DbusBridge {
    fn queue_network(&self, scan: Option<u64>) {
        if let Some(feed) = &self.nm_client
            && !feed.task.is_finished()
        {
            request(&feed.requests, scan);
        } else {
            let _ = self
                .ui_tx
                .send(Snapshot::default().publish(scan.map(|_| false)));
        }
    }

    pub(in crate::backend) fn request_wifi_scan(&self, revision: u64) {
        self.queue_network(Some(revision));
    }

    pub(in crate::backend) fn refresh_network(&self) {
        self.queue_network(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::{mpsc, oneshot};

    // A synthetic source blocks at each operation, so supersession and
    // scan completion are deterministic without sleeps or a system bus.
    struct Fake(mpsc::UnboundedSender<Step>);
    enum Step {
        Read(u64, oneshot::Sender<bool>),
        Scan(u64, oneshot::Sender<bool>),
    }

    impl Source for Fake {
        type Radio = u64;

        async fn scan(&self, observed: u64) -> bool {
            let (out, proceed) = oneshot::channel();
            assert!(self.0.send(Step::Scan(observed, out)).is_ok());
            proceed.await.unwrap()
        }
        async fn read(&self, revision: u64) -> (Snapshot, Option<u64>) {
            let (out, proceed) = oneshot::channel();
            assert!(self.0.send(Step::Read(revision, out)).is_ok());
            if !proceed.await.unwrap() {
                return (Snapshot::default(), None);
            }
            let status = NetworkStatus {
                nm_state: 20,
                connected: false,
                connectivity: 1,
                primary_connection_type: String::new(),
                wifi_enabled: true,
                wifi_hardware_enabled: true,
                active_ssid: None,
                vpn_active: false,
                active_vpn_names: Vec::new(),
            };
            let cache = if revision == 0 {
                WifiCache::StatusOnly
            } else {
                WifiCache::Read {
                    revision,
                    partial: false,
                    scan_allowed: true,
                }
            };
            (
                Snapshot {
                    status: Some(status),
                    cache,
                    ..Default::default()
                },
                (revision != 0).then_some(revision),
            )
        }
    }

    async fn reading(
        steps: &mut mpsc::UnboundedReceiver<Step>,
        revision: u64,
    ) -> oneshot::Sender<bool> {
        let Some(Step::Read(current, done)) = steps.recv().await else {
            panic!("passive read expected");
        };
        assert_eq!(current, revision);
        done
    }

    async fn update(
        events: &mut mpsc::UnboundedReceiver<UiEvent>,
        scan: Option<bool>,
    ) -> WifiCache {
        let Some(UiEvent::NetworkUpdated {
            cache,
            scan: completed,
            ..
        }) = events.recv().await
        else {
            panic!("network update expected");
        };
        assert_eq!(completed, scan);
        cache
    }

    #[tokio::test]
    async fn only_published_radios_scan_once_and_passive_refreshes_coalesce() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (tx, input) = watch::channel(Request::default());
            let (steps, mut rx) = mpsc::unbounded_channel();
            let (ui, mut events) = mpsc::unbounded_channel();
            let worker = tokio::spawn(serve(Fake(steps), input, ui));
            reading(&mut rx, 0).await.send(true).unwrap();
            assert_eq!(update(&mut events, None).await, WifiCache::StatusOnly);

            request(&tx, None);
            let old = reading(&mut rx, 1).await;
            for _ in 0..64 {
                request(&tx, None);
            }
            old.send(true).unwrap();
            reading(&mut rx, 65).await.send(true).unwrap();
            assert!(matches!(
                update(&mut events, None).await,
                WifiCache::Read { revision: 65, .. }
            ));

            // A button from an older list cannot scan the new radio.
            request(&tx, Some(1));
            reading(&mut rx, 66).await.send(true).unwrap();
            assert!(matches!(
                update(&mut events, Some(false)).await,
                WifiCache::Read { revision: 66, .. }
            ));
            request(&tx, Some(66));
            let Some(Step::Scan(66, done)) = rx.recv().await else {
                panic!("scan expected")
            };
            request(&tx, None);
            request(&tx, None);
            done.send(true).unwrap();

            // A passive read that supersedes a scan still reports the
            // outcome once, even when NetworkManager vanishes.
            let stale = reading(&mut rx, 69).await;
            request(&tx, None);
            stale.send(true).unwrap();
            reading(&mut rx, 70).await.send(false).unwrap();
            assert_eq!(
                update(&mut events, Some(true)).await,
                WifiCache::Unavailable
            );
            request(&tx, Some(66));
            reading(&mut rx, 71).await.send(true).unwrap();
            assert!(matches!(
                update(&mut events, Some(false)).await,
                WifiCache::Read { revision: 71, .. }
            ));
            drop(tx);
            worker.await.unwrap();
            assert!(events.try_recv().is_err());
        })
        .await
        .unwrap();
    }
}
