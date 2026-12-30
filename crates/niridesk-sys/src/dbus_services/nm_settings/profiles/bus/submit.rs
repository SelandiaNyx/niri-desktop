//! The only saved-profile write is Update2 with the exact reviewed
//! revision, no reapply and no secret material. For runtime operations
//! request only the selected profile or one existing active object.
//! Never call Device.Disconnect, Delete, AddAndActivate or a UUID lookup.

use super::super::{Action, Change, Route, account, physical::Direct, policy};
use super::{
    Broker, Issue, NM_CONN_IFACE, NM_IFACE, NM_PATH, NmSettingsMap, failure, matches_path,
};
use std::collections::HashMap;
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, proxy::MethodFlags};

const TO_DISK: u32 = 0x01;
const BLOCK_AUTOCONNECT: u32 = 0x20;
const NO_REAPPLY: u32 = 0x40;

fn path(name: &str) -> Result<ObjectPath<'_>, Issue> {
    ObjectPath::try_from(name).map_err(|_| Issue::Changed)
}

impl Broker<'_> {
    pub(in super::super) async fn submit(
        &self,
        change: &Change,
        map: &NmSettingsMap,
        local: impl Future<Output = Result<(), Issue>>,
    ) -> Result<Option<String>, Issue> {
        let before = &change.before;
        let id = &before.identity;
        if id.version == 0
            || map.is_empty()
            || before.route(change.action)? != change.route
            || self.0.id != id.bus
            || self.0.owner != id.owner
            || self.network().await? != *before.network
        {
            return Err(Issue::Changed);
        }
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let profile = self.proxy(&id.profile, NM_CONN_IFACE).await?;
        match &change.route {
            Route::Automatic => {
                // Update2 replaces the entire dictionary. Prove independently
                // that the only outgoing delta is the reviewed boolean.
                let mut saved: NmSettingsMap =
                    profile.call("GetSettings", &()).await.map_err(failure)?;
                let Action::Automatic(value) = change.action else {
                    return Err(Issue::Changed);
                };
                policy::patch(&mut saved, value)?;
                if &saved != map {
                    return Err(Issue::Changed);
                }
            }
            Route::Direct(link) => {
                let binding = self.binding(before, link, map).await?;
                if change.binding.as_ref() != Some(&binding) {
                    return Err(Issue::Changed);
                }
            }
            Route::Tunnel { .. } => {}
        }
        // Device and AP enumeration may take time. Repeat the local seat,
        // SSH and caller permission checks on every route before dispatch.
        local.await?;
        let access = self.access().await?;
        if !access.supported {
            return Err(Issue::Unsupported);
        }
        if !account::identified(&access) {
            return Err(Issue::Session);
        }
        if account::shared(&access, map)? != before.shared
            || !match change.action {
                Action::Automatic(_) => account::can_modify(&access, map),
                _ => account::can_control(&access),
            }
        {
            return Err(Issue::Permission);
        }
        if self.network().await? != *before.network {
            return Err(Issue::Changed);
        }
        if matches!(change.route, Route::Tunnel { .. }) {
            let proof = self.tunnel_proof(before, &change.route, map).await?;
            if change.tunnel.as_deref() != Some(&proof) {
                return Err(Issue::Changed);
            }
        }
        if profile
            .get_property::<bool>("Unsaved")
            .await
            .map_err(failure)?
            || profile
                .get_property::<u32>("Flags")
                .await
                .map_err(failure)?
                != 0
            || profile
                .get_property::<u64>("VersionId")
                .await
                .map_err(failure)?
                != id.version
        {
            return Err(Issue::Changed);
        }
        self.verify().await?;
        let flags = MethodFlags::NO_AUTO_START;
        let output = match (&change.route, change.action) {
            (Route::Automatic, Action::Automatic(value)) => {
                let args = HashMap::from([("version-id", OwnedVariant::from(id.version))]);
                // NO_REAPPLY covers metered/zone, not autoconnection. On
                // an inactive profile block immediate activation until a
                // deliberate manual connection. The preview says so.
                let options = TO_DISK
                    | NO_REAPPLY
                    | if value && !before.summary.is_active {
                        BLOCK_AUTOCONNECT
                    } else {
                        0
                    };
                profile
                    .call_with_flags::<_, _, HashMap<String, OwnedVariant>>(
                        "Update2",
                        flags | MethodFlags::ALLOW_INTERACTIVE_AUTH,
                        &(map, options, args),
                    )
                    .await
                    .map_err(failure)?
                    .ok_or(Issue::Unverified)?;
                None
            }
            (
                Route::Tunnel {
                    device,
                    current: None,
                    ..
                }
                | Route::Direct(Direct {
                    device,
                    current: None,
                    ..
                }),
                Action::Connect,
            ) => {
                // VPN plugins bind through specific_object. WireGuard is
                // a software netdev and must not receive the uplink path.
                let specific = match &change.route {
                    Route::Tunnel { base, .. } if before.summary.conn_type == "vpn" => {
                        base.as_str()
                    }
                    Route::Direct(_) => {
                        change.binding.as_ref().ok_or(Issue::Changed)?.specific()?
                    }
                    _ => "/",
                };
                let result = nm
                    .call_with_flags::<_, _, OwnedObjectPath>(
                        "ActivateConnection",
                        flags,
                        &(path(&id.profile)?, path(device)?, path(specific)?),
                    )
                    .await
                    .map_err(failure)?
                    .ok_or(Issue::Unverified)?;
                if !matches_path(result.as_str(), "ActiveConnection") {
                    return Err(Issue::Unverified);
                }
                Some(result.to_string())
            }
            (
                Route::Tunnel {
                    current: Some(current),
                    ..
                }
                | Route::Direct(Direct {
                    current: Some(current),
                    ..
                }),
                Action::Disconnect,
            ) => {
                nm.call_with_flags::<_, _, ()>("DeactivateConnection", flags, &(path(current)?,))
                    .await
                    .map_err(failure)?
                    .ok_or(Issue::Unverified)?;
                None
            }
            _ => return Err(Issue::Changed),
        };
        self.verify().await.map_err(|_| Issue::Unverified)?;
        Ok(output)
    }
}
