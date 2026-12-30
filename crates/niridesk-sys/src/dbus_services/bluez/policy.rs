//! Exact target selection and safety checks independent of the bus.
//! A path reused by a new owner or an address seen through another radio
//! cannot authorize an operation. Battery and signal changes are expected.

use super::*;

impl Device {
    pub(super) fn same_target(&self, other: &Device) -> bool {
        self.info.object_path == other.info.object_path
            && self.info.address == other.info.address
            && self.address_type == other.address_type
            && self.info.name == other.info.name
            && self.blocked == other.blocked
    }

    pub(super) fn unchanged(&self, other: &Device) -> bool {
        self.same_target(other)
            && self.info.connected == other.info.connected
            && self.info.paired == other.info.paired
            && self.info.trusted == other.info.trusted
            && self.bonded == other.bonded
            && self.kind == other.kind
    }

    pub(super) fn checked(&self, action: Action) -> Result<(), Issue> {
        let state = self.info();
        if self.blocked {
            return Err(Issue::Blocked);
        }
        if action == Action::Pair {
            if state.paired || state.trusted || self.bonded == Some(true) {
                return Err(Issue::Changed);
            }
            if state.connected {
                return Err(Issue::Occupied);
            }
            // A cached nearby object can outlive the peripheral. Only an
            // explicit recent Studio discovery grants a pairing review.
            if !self.discovered() {
                return Err(Issue::ScanFirst);
            }
            return Ok(());
        }
        if !state.paired {
            return Err(Issue::PairFirst);
        }
        match action {
            Action::Connect if !state.connected => Ok(()),
            Action::Disconnect if state.connected => match self.kind {
                Kind::Other => Ok(()),
                Kind::Input => Err(Issue::ProtectedInput),
                Kind::Unknown => Err(Issue::UnknownInput),
            },
            Action::Trust(_) | Action::Forget if state.connected => Err(Issue::Occupied),
            Action::Trust(want) if state.trusted != want => Ok(()),
            Action::Forget => Ok(()),
            _ => Err(Issue::Changed),
        }
    }
}

impl Catalog {
    pub(super) fn matching(&self, wanted: &Adapter) -> Result<&Adapter, Issue> {
        let adapter = self
            .adapters
            .iter()
            .find(|item| item.same_target(wanted))
            .ok_or(Issue::Changed)?;
        if adapter.incomplete() {
            return Err(Issue::Incomplete);
        }
        Ok(adapter)
    }
}

impl Adapter {
    pub(super) fn same_target(&self, other: &Adapter) -> bool {
        self.0.authority == other.0.authority
            && self.info().object_path == other.info().object_path
            && self.info().address == other.info().address
            && self.0.address_type == other.0.address_type
            && self.info().alias == other.info().alias
    }

    pub(super) fn same_links(&self, next: &Adapter, excluding: Option<&Device>) -> bool {
        let links = |d: &&Device| {
            d.info.connected
                && excluding.is_none_or(|skip| skip.info.object_path != d.info.object_path)
        };
        let mut before = self.devices().iter().filter(links);
        let after = next.devices().iter().filter(links);
        before.clone().count() == after.clone().count()
            && before.all(|a| after.clone().any(|b| a.unchanged(b)))
    }

    pub(super) fn ready(&self) -> Result<(), Issue> {
        if self.incomplete() {
            Err(Issue::Incomplete)
        } else if self.info().discovering {
            // Discovery belongs to the requesting bus peer. Never stop
            // another application's session to enable an operation.
            Err(Issue::Discovering)
        } else {
            Ok(())
        }
    }

    pub fn can_scan(&self) -> Result<(), Issue> {
        self.ready()?;
        if !self.info().powered {
            return Err(Issue::PowerOff);
        }
        Ok(())
    }

    pub(super) fn permit(&self, selected: Option<&Device>, action: Action) -> Result<(), Issue> {
        self.ready()?;
        if let Action::Power(want) = action {
            if selected.is_some() || self.info().powered == want {
                return Err(Issue::Changed);
            }
            if self.devices().iter().any(|d| d.info.connected) {
                return Err(Issue::Occupied);
            }
            return Ok(());
        }
        if !self.info().powered {
            return Err(Issue::PowerOff);
        }
        if action == Action::Scan {
            return selected.is_none().then_some(()).ok_or(Issue::Changed);
        }
        let peer = selected.ok_or(Issue::Changed)?;
        if !self.devices().iter().any(|d| d.unchanged(peer)) {
            return Err(Issue::Changed);
        }
        peer.checked(action)
    }
}
