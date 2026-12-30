//! Encode a public temporary Wi-Fi profile. NetworkManager can materialize
//! this request as a runtime keyfile, even with volatile persistence.
//! Only a checked, directed SecretAgent reply may borrow a passphrase.
//! Never add it to a settings map, receipt, argument vector or error.

use super::*;
use zbus::Variant;
use zeroize::Zeroizing;

const NOT_SAVED: u32 = 2;
pub(super) const ORIGIN: &str = "org.niridesk.session";
type Fields<'a> = HashMap<&'static str, Variant<'a>>;
type Request<'a> = HashMap<&'static str, Fields<'a>>;

/// No Debug, Display, Clone or Serialize. This can be consumed only by a
/// new connection request, never by a saved-profile edit or a retry.
pub struct Passphrase(Zeroizing<String>);

impl Passphrase {
    pub fn new(text: &str) -> Result<Self, Issue> {
        if text.is_empty() || text.len() > 255 || text.chars().any(char::is_control) {
            return Err(Issue::BadPassphrase);
        }
        Ok(Self(Zeroizing::new(text.to_owned())))
    }
}

impl Passphrase {
    /// Consume the sole grant. The borrowed value lives just long enough
    /// for zbus to serialize a reply to the verified NM unique name.
    pub(super) async fn respond(
        self,
        connection: &Connection,
        header: &zbus::message::Header<'_>,
    ) -> Result<(), Issue> {
        let fields = HashMap::from([("psk", Variant::from(self.0.as_str()))]);
        let body = HashMap::from([(SECURITY, fields)]);
        connection
            .reply(header, &body)
            .await
            .map_err(|_| Issue::Unverified)
    }
}

pub(super) fn acceptable(auth: WifiSecurity, input: Option<&Passphrase>) -> bool {
    let value = input.map(|v| v.0.as_str());
    match (auth, value) {
        (WifiSecurity::Open | WifiSecurity::Owe, None) => true,
        (WifiSecurity::Wpa2, Some(text)) => {
            text.is_ascii()
                && ((8..=63).contains(&text.len())
                    || text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        }
        (WifiSecurity::Wpa3, Some(_)) => true,
        _ => false,
    }
}

fn key_mgmt(auth: WifiSecurity) -> Result<Option<&'static str>, Issue> {
    match auth {
        WifiSecurity::Wpa2 => Ok(Some("wpa-psk")),
        WifiSecurity::Wpa3 => Ok(Some("sae")),
        WifiSecurity::Owe => Ok(Some("owe")),
        WifiSecurity::Open => Ok(None),
        _ => Err(Issue::WifiRestricted),
    }
}

fn mac_bytes(target: &Hotspot) -> Result<Vec<u8>, Issue> {
    let bytes = target
        .ap
        .bssid
        .split(':')
        .map(|s| u8::from_str_radix(s, 16).map_err(|_| Issue::AccessPoint))
        .collect::<Result<Vec<_>, _>>()?;
    if bytes.len() != 6 {
        return Err(Issue::AccessPoint);
    }
    Ok(bytes)
}

fn settings<'a>(target: &'a Hotspot, user: &str) -> Result<Request<'a>, Issue> {
    // specificObject is a hint: supplicants may otherwise choose a
    // stronger radio with the same SSID. Bind the profile before activation.
    let mac = mac_bytes(target)?;
    if user.is_empty() || user.contains(':') {
        return Err(Issue::Incomplete);
    }
    let mut map = HashMap::from([
        (
            "connection",
            HashMap::from([
                ("id", Variant::from(target.ap.ssid.as_str())),
                ("type", Variant::from(WIFI)),
                ("autoconnect", false.into()),
                ("permissions", Variant::from(vec![format!("user:{user}:")])),
                (
                    "interface-name",
                    Variant::from(target.adapter.interface.as_str()),
                ),
            ]),
        ),
        (
            WIFI,
            HashMap::from([
                ("mode", Variant::from("infrastructure")),
                ("ssid", Variant::from(target.ap.ssid.as_bytes().to_vec())),
                ("bssid", Variant::from(mac)),
            ]),
        ),
        (
            "user",
            HashMap::from([("data", Variant::from(HashMap::from([(ORIGIN, "1")])))]),
        ),
    ]);
    if let Some(key) = key_mgmt(target.view.security)? {
        let mut fields = HashMap::from([
            ("key-mgmt", Variant::from(key)),
            ("proto", Variant::from(vec!["rsn"])),
        ]);
        if matches!(
            target.view.security,
            WifiSecurity::Wpa2 | WifiSecurity::Wpa3
        ) {
            fields.insert("psk-flags", NOT_SAVED.into());
        }
        map.insert(SECURITY, fields);
    }
    Ok(map)
}

/// The specific object is only a hint. Even a single visible AP does
/// not prove a saved profile will stay on the selected BSSID.
pub(super) fn pins_ap(settings: &NmSettingsMap, target: &Hotspot) -> bool {
    let Ok(expected) = mac_bytes(target) else {
        return false;
    };
    settings
        .get(WIFI)
        .and_then(|s| s.get("bssid"))
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<u8>::try_from(v).ok())
        == Some(expected)
}

pub(super) fn own_public(settings: &NmSettingsMap, target: &Hotspot, actor: &str) -> bool {
    let Some(meta) = settings.get("connection") else {
        return false;
    };
    let Ok(users) = meta
        .get("permissions")
        .ok_or(())
        .and_then(|v| v.try_clone().map_err(|_| ()))
        .and_then(|value| Vec::<String>::try_from(value).map_err(|_| ()))
    else {
        return false;
    };
    let [owner] = users.as_slice() else {
        return false;
    };
    if owner
        .strip_suffix(':')
        .unwrap_or(owner)
        .strip_prefix("user:")
        != Some(actor)
        || !matches!(meta.get("autoconnect").map(bool::try_from), Some(Ok(false)))
        || meta
            .get("interface-name")
            .and_then(|v| <&str>::try_from(v).ok())
            != Some(target.interface())
    {
        return false;
    }
    // Seeing the intended AP once is insufficient. A profile without
    // the requested six-byte pin could still roam to a different radio.
    if !pins_ap(settings, target)
        || settings
            .get(WIFI)
            .and_then(|s| s.get("mode"))
            .and_then(|v| <&str>::try_from(v).ok())
            != Some("infrastructure")
    {
        return false;
    }
    let tag = settings
        .get("user")
        .and_then(|s| s.get("data"))
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| HashMap::<String, String>::try_from(v).ok());
    if tag.as_ref().and_then(|m| m.get(ORIGIN)).map(String::as_str) != Some("1") {
        return false;
    }
    match (key_mgmt(target.view.security), settings.get(SECURITY)) {
        (Ok(None), None) => true,
        (Ok(Some(expected)), Some(data)) => {
            data.get("key-mgmt").and_then(|v| <&str>::try_from(v).ok()) == Some(expected)
                && data
                    .get("proto")
                    .and_then(|v| v.try_clone().ok())
                    .and_then(|v| Vec::<String>::try_from(v).ok())
                    .is_some_and(|protocols| protocols == ["rsn"])
                && !data.contains_key("psk")
                && (expected == "owe"
                    || data.get("psk-flags").and_then(|v| u32::try_from(v).ok()) == Some(NOT_SAVED))
        }
        _ => false,
    }
}

pub(super) async fn add(
    broker: &Broker<'_>,
    target: &Hotspot,
    user: &str,
) -> Result<(String, String), Issue> {
    let p = broker.proxy(NM_PATH, NM_IFACE).await?;
    let device =
        zbus::ObjectPath::try_from(target.adapter.path.as_str()).map_err(|_| Issue::Changed)?;
    let ap = zbus::ObjectPath::try_from(target.ap.path.as_str()).map_err(|_| Issue::Changed)?;
    let public = settings(target, user)?;
    let options = HashMap::from([("persist", Variant::from("volatile"))]);
    type Answer = (
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedVariant>,
    );
    // Do not retry with AddAndActivateConnection. That API defaults to
    // writing a system profile even when a transient one was requested.
    let (profile, active, _) = p
        .call_with_flags::<_, _, Answer>(
            "AddAndActivateConnection2",
            MethodFlags::NO_AUTO_START,
            &(public, device, ap, options),
        )
        .await
        .map_err(failure)?
        .ok_or(Issue::Unverified)?;
    if !matches_path(profile.as_str(), "Settings")
        || !matches_path(active.as_str(), "ActiveConnection")
    {
        return Err(Issue::Unverified);
    }
    Ok((profile.to_string(), active.to_string()))
}
