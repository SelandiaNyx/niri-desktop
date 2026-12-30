//! A discovery session belongs to one D-Bus connection, not to the global
//! Discovering boolean. Hold that connection through the explicit stop,
//! unmap, cancellation or deadline. Never adopt another client's scan.

use super::{bus::Broker, *};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

const WINDOW: Duration = Duration::from_secs(15);

pub struct Discovery {
    change: Change,
    stop: oneshot::Receiver<()>,
}

/// Dropping this handle also wakes the worker. No async work or implicit
/// cleanup is scheduled from a GTK destructor.
pub struct Stop(oneshot::Sender<()>);

impl Stop {
    pub fn stop(self) {
        let _ = self.0.send(());
    }
}

impl Change {
    pub fn discovery(self) -> Result<(Discovery, Stop), Issue> {
        if self.request.action() != Action::Scan {
            return Err(Issue::Unsupported);
        }
        let (tx, stop) = oneshot::channel();
        Ok((Discovery { change: self, stop }, Stop(tx)))
    }
}

impl Discovery {
    pub async fn run(self) -> Result<Catalog, Issue> {
        let _lock = WRITER.try_lock().map_err(|_| Issue::Busy)?;
        // A dedicated connection is also the last line of defense when a
        // StopDiscovery response is lost or the desktop process exits.
        let conn = timeout(READ, bus::local())
            .await
            .map_err(|_| Issue::Timeout)??;
        let server = timeout(READ, Broker::open(&conn))
            .await
            .map_err(|_| Issue::Timeout)??;
        self.run_on(&server, WINDOW).await
    }

    pub(super) async fn run_on(
        mut self,
        server: &Broker<'_>,
        window: Duration,
    ) -> Result<Catalog, Issue> {
        self.change.recheck(server).await?;
        if !matches!(
            self.stop.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) {
            return Err(Issue::Cancelled);
        }
        let before = &self.change.request.before;
        let path = before.info().object_path.as_str();
        let opened = Instant::now();
        if let Err(issue) = server.discovery(path, true).await {
            if issue == Issue::Unverified {
                // A lost Start reply may still have created a lease. Only
                // this dedicated connection and verified owner are eligible.
                let _ = server.discovery(path, false).await;
            }
            return Err(issue);
        }
        let sample = async {
            // A different peer may be scanning concurrently. A positive
            // StartDiscovery reply establishes ownership of our own session.
            // The property change can trail the method reply. Wait for
            // positive evidence for a bounded time, never poll at rest.
            timeout(window.min(Duration::from_secs(2)), async {
                loop {
                    let started = server.catalog().await?;
                    let adapter = started.matching(before)?;
                    if !adapter.info().powered {
                        return Err(Issue::Changed);
                    }
                    if adapter.info().discovering {
                        return Ok(());
                    }
                    tokio::select! {
                        _ = sleep(Duration::from_millis(100)) => {}
                        _ = &mut self.stop => return Err(Issue::Cancelled),
                    }
                }
            })
            .await
            .map_err(|_| Issue::Unverified)??;
            // Count the Start request and final signal read inside our
            // budget. A user stop should not wait a full D-Bus timeout
            // for one last sample, even if the service is wedged.
            let reserve = (window / 5).min(Duration::from_millis(600));
            let wait = window.saturating_sub(opened.elapsed() + reserve);
            tokio::select! {
                _ = sleep(wait) => {}
                _ = &mut self.stop => {}
            }
            let left = reserve.min(window.saturating_sub(opened.elapsed()));
            let seen = timeout(left, server.catalog())
                .await
                .map_err(|_| Issue::Timeout)??;
            let radio = seen.matching(before)?;
            if !radio.info().powered || !radio.info().discovering {
                return Err(Issue::Changed);
            }
            Ok(radio.clone())
        }
        .await;
        // Even a failed observation must release our own discovery lease.
        // An owner replacement cannot receive this method. The private
        // connection will close when the worker returns.
        server
            .discovery(path, false)
            .await
            .map_err(|_| Issue::Unverified)?;
        let seen = sample?;
        let mut after = timeout(READ, server.catalog())
            .await
            .map_err(|_| Issue::Unverified)?
            .map_err(|_| Issue::Unverified)?;
        let adapter = after
            .adapters
            .iter_mut()
            .find(|a| a.same_target(before))
            .ok_or(Issue::Changed)?;
        if adapter.incomplete() || !adapter.info().powered {
            return Err(Issue::Changed);
        }
        let observed = Instant::now();
        // RSSI commonly disappears once discovery stops. Match it on the
        // active snapshot, but expose only the exact post-stop object.
        for device in &mut Arc::make_mut(&mut adapter.0).devices {
            if seen.devices().iter().any(|peer| {
                // An RSSI value can be left over from another client.
                // Require new or changed observation on this exact path.
                peer.unchanged(device)
                    && peer.signal.is_some()
                    && before
                        .devices()
                        .iter()
                        .find(|old| old.info.object_path == peer.info.object_path)
                        .is_none_or(|old| old.signal != peer.signal)
            }) {
                device.observed = Some(observed);
            }
        }
        Ok(after)
    }
}
