//! Native NetworkManager optimistic concurrency. The settings API and
//! Device.Reapply have different version counters. Never use version zero,
//! an empty replacement or an activation fallback. NM mediates Polkit.

use super::super::super::types_and_encode::{NM_CONN_IFACE, NmSettingsMap};
use super::super::{DnsChange, DnsScope};
use super::{Broker, DnsIssue, NM_DEVICE_IFACE, failure};
use std::collections::HashMap;
use zbus::{OwnedVariant, proxy::MethodFlags};

/// NMDeviceReapplyFlags, available since 1.42. The same numeric bit has a
/// wholly different meaning in NMSettingsUpdate2Flags.
const PRESERVE_EXTERNAL_IP: u32 = 0x1;
const TO_DISK: u32 = 0x1;
const NO_REAPPLY: u32 = 0x40;

impl Broker<'_> {
    pub(in super::super) async fn write(
        &self,
        change: &DnsChange,
        map: &NmSettingsMap,
    ) -> Result<(), DnsIssue> {
        let device = &change.before.device;
        let version = change.before.states[change.scope.index()].version;
        if version == 0 || map.is_empty() {
            return Err(DnsIssue::Unsupported);
        }
        self.service.verify().await.map_err(|_| DnsIssue::Changed)?;
        let flags = MethodFlags::NO_AUTO_START | MethodFlags::ALLOW_INTERACTIVE_AUTH;
        match change.scope {
            DnsScope::Live => {
                let dev = self.proxy(&device.device, NM_DEVICE_IFACE).await?;
                dev.call_with_flags::<_, _, ()>(
                    "Reapply",
                    flags,
                    &(map, version, PRESERVE_EXTERNAL_IP),
                )
                .await
                .map_err(failure)?
                .ok_or(DnsIssue::Unverified)?;
            }
            DnsScope::Saved => {
                let profile = self.proxy(&device.profile, NM_CONN_IFACE).await?;
                let args = HashMap::from([("version-id", OwnedVariant::from(version))]);
                profile
                    .call_with_flags::<_, _, HashMap<String, OwnedVariant>>(
                        "Update2",
                        flags,
                        &(map, TO_DISK | NO_REAPPLY, args),
                    )
                    .await
                    .map_err(failure)?
                    .ok_or(DnsIssue::Unverified)?;
            }
        }
        self.service
            .verify()
            .await
            .map_err(|_| DnsIssue::Unverified)
    }
}
