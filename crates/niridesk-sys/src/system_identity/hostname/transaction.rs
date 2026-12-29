//! Authenticate and immediately repeat local and D-Bus checks on the same
//! pinned system-bus connection before SetStaticHostname. hostnamed itself
//! writes atomically and still enforces policy. No automatic retries after a
//! partial change, timeout, missed reply or inconsistent kernel/file readback.

use super::super::bus::{self, Activation, Endpoint};
use super::{HostnameChange, HostnameIssue as E, HostnameState, read_hostname_state};
use crate::polkit::{PkexecError, authorize_hostname};
use std::time::Duration;
use tokio::time::timeout;
use zbus::{Proxy, proxy::MethodFlags};

const BOUND: Duration = Duration::from_secs(5);

struct Report {
    state: HostnameState,
    runtime: String,
    saved: String,
    source: String,
    default: String,
}

impl Report {
    /// A transient value would be lost by writing a static name. Clearing a
    /// newly created file restores the current system default, never DHCP.
    fn verify(&self) -> Result<(), E> {
        if self.saved != self.state.saved.as_deref().unwrap_or_default()
            || self.runtime != self.state.current
        {
            return Err(E::Changed);
        }
        match (&self.state.saved, self.source.as_str()) {
            (Some(name), "static") if name == &self.runtime => Ok(()),
            (None, "default") if self.default == self.runtime => Ok(()),
            _ => Err(E::Transient),
        }
    }
}

trait Host {
    async fn report(&self) -> Result<Report, E>;
    async fn authorize(&self) -> Result<(), E>;
    async fn publish(&self, value: &str) -> Result<(), E>;
}

struct Client(Proxy<'static>);
impl Client {
    async fn open() -> Result<Self, E> {
        timeout(BOUND, bus::bind(Endpoint::Host, Activation::Requested))
            .await
            .map_err(|_| E::TimedOut)?
            .map(Self)
            .map_err(|_| E::Unavailable)
    }
}

impl Host for Client {
    async fn report(&self) -> Result<Report, E> {
        timeout(BOUND, async {
            let client = &self.0;
            bus::current(Endpoint::Host, client)
                .await
                .map_err(|_| E::Changed)?;
            let (runtime, saved, source, default) = tokio::try_join!(
                client.get_property::<String>("Hostname"),
                client.get_property::<String>("StaticHostname"),
                client.get_property::<String>("HostnameSource"),
                client.get_property::<String>("DefaultHostname"),
            )
            .map_err(|_| E::Unavailable)?;
            let state = read_hostname_state().await?;
            bus::current(Endpoint::Host, client)
                .await
                .map_err(|_| E::Changed)?;
            Ok(Report {
                state,
                runtime,
                saved,
                source,
                default,
            })
        })
        .await
        .map_err(|_| E::TimedOut)?
    }

    async fn authorize(&self) -> Result<(), E> {
        authorize_hostname(self.0.connection())
            .await
            .map_err(|e| match e {
                PkexecError::Dismissed => E::Cancelled,
                PkexecError::TimedOut { .. } => E::TimedOut,
                _ => E::Unauthorized,
            })
    }

    async fn publish(&self, value: &str) -> Result<(), E> {
        // Never let the daemon open a second dialog after the final file
        // comparison. A policy without retained grants leaves this read-only.
        let sent = timeout(
            Duration::from_secs(15),
            self.0.call_with_flags::<_, _, ()>(
                "SetStaticHostname",
                MethodFlags::NO_AUTO_START,
                &(value, false),
            ),
        )
        .await
        .map_err(|_| E::Unconfirmed)?;
        match sent {
            Ok(Some(())) => Ok(()),
            Err(zbus::Error::MethodError(name, ..))
                if matches!(
                    name.as_str(),
                    "org.freedesktop.PolicyKit1.Error.NotAuthorized"
                        | "org.freedesktop.DBus.Error.AccessDenied"
                        | "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
                ) =>
            {
                Err(E::Unauthorized)
            }
            _ => Err(E::Unconfirmed),
        }
    }
}

impl HostnameChange {
    async fn verify(&self, host: &impl Host) -> Result<(), E> {
        let report = host.report().await?;
        report.verify()?;
        if report.state != self.before || (self.desired.is_none() && report.default != self.kernel)
        {
            return Err(E::Changed);
        }
        Ok(())
    }

    pub(super) async fn check(&self) -> Result<(), E> {
        self.verify(&Client::open().await?).await
    }

    /// Return the exact inverse of the confirmed change. It must pass all
    /// comparisons again. A stale dialog can never clear a replacement file.
    pub async fn apply(&self) -> Result<HostnameChange, E> {
        static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = WRITER.try_lock().map_err(|_| E::Busy)?;
        self.run(&Client::open().await?).await
    }

    async fn run(&self, host: &impl Host) -> Result<HostnameChange, E> {
        self.verify(host).await?;
        host.authorize().await?;
        self.verify(host).await?;
        let reply = host
            .publish(self.desired.as_deref().unwrap_or_default())
            .await;
        // The daemon can have published /etc/hostname before failing to set
        // the kernel name. An ambiguous response must never be reclassified
        // as success or trigger another write, even when the bytes match.
        let report = host.report().await.map_err(|_| E::Unconfirmed)?;
        report.verify().map_err(|_| E::Unconfirmed)?;
        let now = report.state;
        if reply == Err(E::Unauthorized) && now == self.before {
            return Err(E::Unauthorized);
        }
        if reply.is_err()
            || now.current != self.kernel
            || now.saved != self.desired
            || now.aliases != self.before.aliases
        {
            return Err(E::Unconfirmed);
        }
        Ok(HostnameChange {
            before: now,
            desired: self.before.saved.clone(),
            kernel: self.before.current.clone(),
        })
    }
}

#[cfg(test)]
#[path = "transaction_tests.rs"]
mod tests;
