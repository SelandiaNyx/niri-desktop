//! A one-shot answer on the same private system-bus connection that creates
//! a volatile Wi-Fi profile. NM discards a NOT_SAVED PSK from its keyfile
//! and can request it back during activation. There is no background agent,
//! secret lookup, retry, persistent storage or general object server here.
//! Dropping the owning connection also unregisters a cancelled operation.

use super::super::super::policy;
use super::super::NM_CONN_IFACE;
use super::review::same_ssid;
use super::*;
use futures_util::StreamExt;
use std::num::NonZeroUsize;
use zbus::{
    MatchRule, Message, MessageStream,
    message::{Flags, Type},
};

pub(super) const MANAGER: &str = "org.freedesktop.NetworkManager.AgentManager";
pub(super) const REGISTRY: &str = "/org/freedesktop/NetworkManager/AgentManager";
pub(super) const AGENT: &str = "org.freedesktop.NetworkManager.SecretAgent";
pub(super) const OBJECT: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const ID: &str = "org.niridesk.studio.temporary";
const DECLINE: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
const LIMIT: usize = 128 * 1024;
type Question = (NmSettingsMap, OwnedObjectPath, String, Vec<String>, u32);

pub(super) struct Agent {
    connection: Connection,
    inbox: MessageStream,
    owner: String,
    destination: String,
}

impl Agent {
    pub(super) async fn start(broker: &Broker<'_>) -> Result<Self, Issue> {
        let p = broker.proxy(REGISTRY, MANAGER).await?;
        let conn = p.connection();
        let owner = broker.0.owner.clone();
        let destination = conn.unique_name().ok_or(Issue::Unavailable)?.to_string();
        // Queue only calls from this already verified NM. A request can
        // precede AddAndActivateConnection2's reply, but we must not hand
        // over the input until we have the returned, previously unused path.
        let rule = MatchRule::builder()
            .msg_type(Type::MethodCall)
            .sender(owner.as_str())
            .destination(destination.as_str())
            .path(OBJECT)
            .interface(AGENT)
            .build()
            .map_err(failure)?;
        let inbox = MessageStream::for_match_rule(rule, conn, NonZeroUsize::new(8))
            .await
            .map_err(failure)?;
        p.call_with_flags::<_, _, ()>(
            "RegisterWithCapabilities",
            MethodFlags::NO_AUTO_START,
            &(ID, 0u32),
        )
        .await
        .map_err(failure)?
        .ok_or(Issue::Unavailable)?;
        Ok(Self {
            connection: conn.clone(),
            inbox,
            owner,
            destination,
        })
    }

    pub(super) async fn stop(self, broker: &Broker<'_>) {
        // Do not keep the credential alive while unregistering. Losing
        // the bus also revokes this registration. No fallback to a new NM.
        drop(self);
        let _ = timeout(Duration::from_secs(1), async {
            if let Ok(p) = broker.proxy(REGISTRY, MANAGER).await {
                let _ = p
                    .call_with_flags::<_, _, ()>("Unregister", MethodFlags::NO_AUTO_START, &())
                    .await;
            }
        })
        .await;
    }

    fn directed(&self, msg: &Message) -> bool {
        let h = msg.header();
        msg.message_type() == Type::MethodCall
            && h.sender().map(|s| s.as_str()) == Some(self.owner.as_str())
            && h.destination().map(|s| s.as_str()) == Some(self.destination.as_str())
            && h.path().map(|s| s.as_str()) == Some(OBJECT)
            && h.interface().map(|s| s.as_str()) == Some(AGENT)
            && !msg
                .primary_header()
                .flags()
                .contains(Flags::NO_REPLY_EXPECTED)
    }

    async fn decline(&self, msg: &Message) {
        let _ = self
            .connection
            .reply_error(&msg.header(), DECLINE, &("No matching request",))
            .await;
    }

    pub(super) async fn answer(
        &mut self,
        broker: &Broker<'_>,
        join: &Join,
        path: &str,
        pass: Passphrase,
    ) -> Result<(), Issue> {
        // Refuse unrelated requests without consulting any stored secrets.
        // The caller bounds this loop in time as well as number of calls.
        for _ in 0..8 {
            let msg = self
                .inbox
                .next()
                .await
                .ok_or(Issue::Unverified)?
                .map_err(failure)?;
            if !self.directed(&msg) {
                continue;
            }
            let h = msg.header();
            if h.member().map(|s| s.as_str()) == Some("CancelGetSecrets") {
                let selected = msg
                    .body()
                    .deserialize::<(OwnedObjectPath, String)>()
                    .is_ok_and(|(object, setting)| object.as_str() == path && setting == SECURITY);
                let _ = self.connection.reply(&h, &()).await;
                if selected {
                    return Err(Issue::Unverified);
                }
                continue;
            }
            if h.member().map(|s| s.as_str()) != Some("GetSecrets") || msg.body().len() > LIMIT {
                self.decline(&msg).await;
                continue;
            }
            let Ok((public, object, setting, hints, flags)) = msg.body().deserialize::<Question>()
            else {
                self.decline(&msg).await;
                continue;
            };
            if object.as_str() != path || setting != SECURITY {
                self.decline(&msg).await;
                continue;
            }
            // Allow interactions requested by the user, never a retry
            // after a bad key (REQUEST_NEW), nor an unknown flag family.
            if flags & !0x0d != 0
                || flags & 1 == 0
                || !hints.iter().all(|hint| hint == "psk")
                || !matches_join(&public, join)
                || !fresh_profile(broker, path, join, &public)
                    .await
                    .unwrap_or(false)
            {
                self.decline(&msg).await;
                return Err(Issue::Unverified);
            }
            return pass.respond(&self.connection, &h).await;
        }
        Err(Issue::Unverified)
    }
}

fn matches_join(public: &NmSettingsMap, join: &Join) -> bool {
    let target = &join.target;
    let Some(meta) = public.get("connection") else {
        return false;
    };
    policy::safe_keys(public)
        && meta.get("id").and_then(|v| <&str>::try_from(v).ok()) == Some(target.ap.ssid.as_str())
        && meta.get("type").and_then(|v| <&str>::try_from(v).ok()) == Some(WIFI)
        && same_ssid(public, &target.ap.ssid) == Ok(true)
        && wire::own_public(public, target, &join.actor)
}

async fn fresh_profile(
    broker: &Broker<'_>,
    path: &str,
    join: &Join,
    question: &NmSettingsMap,
) -> Result<bool, Issue> {
    let p = broker.proxy(path, NM_CONN_IFACE).await?;
    let current: NmSettingsMap = p.call("GetSettings", &()).await.map_err(failure)?;
    let Some(uuid) = current
        .get("connection")
        .and_then(|m| m.get("uuid"))
        .and_then(|v| <&str>::try_from(v).ok())
    else {
        return Ok(false);
    };
    let flags: u32 = p.get_property("Flags").await.map_err(failure)?;
    let unsaved: bool = p.get_property("Unsaved").await.map_err(failure)?;
    let file: String = p.get_property("Filename").await.map_err(failure)?;
    broker.verify().await?;
    Ok(super::super::super::super::access::uuid_valid(uuid)
        && question
            .get("connection")
            .and_then(|m| m.get("uuid"))
            .and_then(|v| <&str>::try_from(v).ok())
            == Some(uuid)
        && flags == session::VOLATILE_UNSAVED
        && unsaved
        && session::temporary_location(&file)
        && matches_join(&current, join))
}
