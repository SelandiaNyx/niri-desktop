//! Network clock aggregate status and the existing system-timezone proxy.
//! The NTP property may reflect multiple services. It never authorizes an
//! operation. Only explicit requests may activate timedated.

pub(crate) use super::bus::Activation;
use super::bus::{self, Endpoint};
use std::time::Duration;
use zbus::Proxy;

const TIMEOUT: Duration = Duration::from_secs(4);

pub(crate) async fn proxy(mode: Activation) -> Result<Proxy<'static>, ()> {
    bus::bind(Endpoint::Time, mode).await
}

pub(super) async fn status(mode: Activation) -> (Option<bool>, Option<bool>) {
    tokio::time::timeout(TIMEOUT, async {
        let Ok(client) = proxy(mode).await else {
            return (None, None);
        };
        let observed = tokio::join!(
            async { client.get_property::<bool>("NTP").await.ok() },
            async { client.get_property::<bool>("NTPSynchronized").await.ok() }
        );
        if bus::current(Endpoint::Time, &client).await.is_ok() {
            observed
        } else {
            (None, None)
        }
    })
    .await
    .unwrap_or_default()
}
