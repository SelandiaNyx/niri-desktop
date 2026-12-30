//! Fake NM asks back over the synthetic bus. Never touch real network
//! settings or request a real credential. Check the destination, wrong
//! profile refusal and a single directed reply independently of activation.
use super::fixture::{Model, Shared};
use super::*;

pub(super) struct Registry(pub(super) Shared);

#[zbus::interface(name = "org.freedesktop.NetworkManager.AgentManager")]
impl Registry {
    fn register_with_capabilities(
        &self,
        id: &str,
        capabilities: u32,
        #[zbus(header)] h: zbus::message::Header<'_>,
    ) {
        assert_eq!(id, "org.niridesk.studio.temporary");
        assert_eq!(capabilities, 0);
        let mut state = self.0.lock().unwrap();
        assert!(
            state
                .registered
                .replace(h.sender().unwrap().to_string())
                .is_none()
        );
    }
    async fn unregister(&self, #[zbus(header)] h: zbus::message::Header<'_>) {
        let task = {
            let mut state = self.0.lock().unwrap();
            assert_eq!(
                state.registered.take().as_deref(),
                Some(h.sender().unwrap().as_str())
            );
            state.challenge.take()
        };
        if let Some(task) = task {
            let accepted = task.await.unwrap();
            self.0.lock().unwrap().answered += u32::from(accepted);
        }
    }
}

pub(super) fn request(m: &mut Model, conn: &Connection, caller: &str, path: &'static str) {
    let mut public = m.stored.as_ref().unwrap().clone();
    let Some(auth) = public.get(SECURITY) else {
        return;
    };
    if !auth.contains_key("psk-flags") {
        return;
    }
    assert_eq!(m.registered.as_deref(), Some(caller));
    let dest = caller.to_owned();
    let conn = conn.clone();
    let defect = m.defect;
    m.challenge = Some(tokio::spawn(async move {
        // A different path with the same metadata must get no credential.
        let ask = |profile: &'static str, flags: u32| {
            (
                OwnedObjectPath::try_from(profile).unwrap(),
                SECURITY,
                Vec::<String>::new(),
                flags,
            )
        };
        let (decoy, setting, hints, flags) = ask("/org/freedesktop/NetworkManager/Settings/99", 5);
        let other = conn
            .call_method(
                Some(dest.as_str()),
                agent::OBJECT,
                Some(agent::AGENT),
                "GetSecrets",
                &(&public, decoy, setting, hints, flags),
            )
            .await;
        assert!(
            matches!(other,Err(zbus::Error::MethodError(name,_,_)) if name.as_str().ends_with("NoSecrets"))
        );
        let (path, setting, hints, flags) = ask(path, if defect == 1 { 7 } else { 5 });
        if defect == 2 {
            public.get_mut("connection").unwrap().remove("uuid");
        }
        if defect == 3 {
            public.get_mut(WIFI).unwrap().remove("bssid");
        }
        if defect == 4 {
            conn.call_method(
                Some(dest.as_str()),
                agent::OBJECT,
                Some(agent::AGENT),
                "CancelGetSecrets",
                &(path, setting),
            )
            .await
            .unwrap();
            return false;
        }
        let result = conn
            .call_method(
                Some(dest.as_str()),
                agent::OBJECT,
                Some(agent::AGENT),
                "GetSecrets",
                &(public, path, setting, hints, flags),
            )
            .await;
        let response = match result {
            Ok(response) => response,
            Err(zbus::Error::MethodError(name, _, _)) if name.as_str().ends_with("NoSecrets") => {
                return false;
            }
            _ => panic!("unexpected secret agent result"),
        };
        let reply: NmSettingsMap = response.body().deserialize().unwrap();
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[SECURITY].len(), 1);
        assert!(<&str>::try_from(&reply[SECURITY]["psk"]).ok() == Some(FIXTURE_PASS));
        true
    }));
}
