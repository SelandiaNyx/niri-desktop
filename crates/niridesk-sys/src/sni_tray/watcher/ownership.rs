//! Validate SNI registrations against the session bus. Some KDE applications register
//! on their shared connection but export each item on a dedicated connection. This
//! exception applies only at registration. Actions always target the unique exporter.

use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, Weak};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{Pid, PidfdFlags, pidfd_open},
};
use zbus::{
    Connection,
    fdo::{ConnectionCredentials, DBusProxy, Error},
    names::BusName,
};

use super::super::{OWNER_PID_QUERY_TIMEOUT, SniServiceAddress};
use super::registry::MAX_WATCHER_ITEMS;

#[cfg(test)]
mod tests;

fn denied() -> Error {
    Error::AccessDenied("SNI registration ownership could not be verified".into())
}

fn running(fd: &impl AsFd) -> bool {
    matches!(
        poll(
            &mut [PollFd::new(fd, PollFlags::IN)],
            Some(&Timespec::default())
        ),
        Ok(0)
    )
}

fn identity(peer: &ConnectionCredentials) -> Option<(u32, u32)> {
    Some((
        peer.unix_user_id()?,
        peer.process_id().filter(|pid| *pid > 0)?,
    ))
}

fn common_process(
    caller: &ConnectionCredentials,
    exporter: &ConnectionCredentials,
) -> Option<(u32, u32)> {
    let principal = identity(caller)?;
    (identity(exporter)? == principal).then_some(principal)
}

/// Keep the broker's process descriptors alive through both observations. Older session
/// buses omit ProcessFD, so pin the observed PID locally before re-reading credentials.
/// If the kernel or sandbox denies both, fail only the cross-connection exception.
struct Pair {
    caller: ConnectionCredentials,
    exporter: ConnectionCredentials,
    local: Option<OwnedFd>,
}

impl Pair {
    async fn capture(
        bus: &DBusProxy<'_>,
        caller: BusName<'_>,
        exporter: BusName<'_>,
    ) -> Option<Self> {
        let (caller, exporter) = tokio::try_join!(
            bus.get_connection_credentials(caller),
            bus.get_connection_credentials(exporter),
        )
        .ok()?;
        let principal = common_process(&caller, &exporter)?;
        let local = if caller.process_fd().is_none() || exporter.process_fd().is_none() {
            let pid = Pid::from_raw(principal.1.try_into().ok()?)?;
            Some(pidfd_open(pid, PidfdFlags::empty()).ok()?)
        } else {
            None
        };
        let pair = Self {
            caller,
            exporter,
            local,
        };
        pair.live().then_some(pair)
    }

    fn live(&self) -> bool {
        self.caller.process_fd().is_none_or(running)
            && self.exporter.process_fd().is_none_or(running)
            && self.local.as_ref().is_none_or(running)
    }
}

/// A broker lookup must not automatically start an absent application. Neither the
/// registration argument nor the sending connection alone identifies an alias owner.
pub(super) async fn resolve(
    conn: &Connection,
    mut address: SniServiceAddress,
) -> Result<Arc<SniServiceAddress>, Error> {
    let owner = tokio::time::timeout(OWNER_PID_QUERY_TIMEOUT, async {
        let bus = DBusProxy::new(conn).await.ok()?;
        let name = BusName::try_from(address.bus_name.as_str()).ok()?;
        bus.get_name_owner(name).await.ok()
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(denied)?;
    if !owner.as_str().starts_with(':') {
        return Err(denied());
    }
    address.unique_owner = Some(owner.to_string());
    Ok(Arc::new(address))
}

pub(super) async fn authorize(
    conn: &Connection,
    address: &SniServiceAddress,
    caller: &str,
) -> Result<(), Error> {
    tokio::time::timeout(OWNER_PID_QUERY_TIMEOUT, async {
        let bus = DBusProxy::new(conn).await.ok()?;
        let destination = BusName::try_from(address.bus_name.as_str()).ok()?;
        let owner = address.unique_owner.as_deref()?;
        let pair = if caller == owner {
            None
        } else {
            let source = BusName::try_from(caller).ok()?;
            let target = BusName::try_from(owner).ok()?;
            if bus.get_name_owner(source.clone()).await.ok()?.as_str() != caller {
                return None;
            }
            let first = Pair::capture(&bus, source.clone(), target.clone()).await?;
            let last = Pair::capture(&bus, source.clone(), target).await?;
            if identity(&first.caller) != identity(&last.caller)
                || bus.get_name_owner(source).await.ok()?.as_str() != caller
            {
                return None;
            }
            Some((first, last))
        };
        // The alias may have moved while checking credentials. The verified owner
        // is the exporter, even when the registrar later closes its own connection.
        if bus.get_name_owner(destination).await.ok()?.as_str() != owner
            || pair
                .as_ref()
                .is_some_and(|(first, last)| !first.live() || !last.live())
        {
            return None;
        }
        Some(())
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(denied)
}

/// Hold no registry lock across a round trip. A delayed check is revoked on owner loss
/// or if a later registration from a different exporter committed first. Weak entries
/// left by cancelled calls are bounded and removed before the next admission.
#[derive(Default)]
pub(super) struct Pending(Vec<Weak<SniServiceAddress>>);

impl Pending {
    pub(super) fn begin(&mut self, address: &Arc<SniServiceAddress>) -> Result<(), Error> {
        self.0.retain(|entry| entry.strong_count() != 0);
        if self.0.len() >= MAX_WATCHER_ITEMS {
            return Err(Error::LimitsExceeded(
                "Too many pending SNI registrations".into(),
            ));
        }
        self.0.push(Arc::downgrade(address));
        Ok(())
    }

    pub(super) fn finish(&mut self, address: &Arc<SniServiceAddress>) -> Result<(), Error> {
        let index = self
            .0
            .iter()
            .position(|entry| entry.as_ptr() == Arc::as_ptr(address))
            .ok_or_else(denied)?;
        self.0.remove(index);
        for entry in &mut self.0[..index] {
            if entry.upgrade().is_some_and(|old| {
                old.bus_name == address.bus_name && old.unique_owner != address.unique_owner
            }) {
                *entry = Weak::new();
            }
        }
        Ok(())
    }

    pub(super) fn departed(&mut self, name: &str, owner: &str) {
        self.0.retain(|entry| {
            entry.upgrade().is_some_and(|item| {
                item.unique_owner.as_deref() != Some(owner)
                    || (name != owner && item.bus_name != name)
            })
        });
    }
}
