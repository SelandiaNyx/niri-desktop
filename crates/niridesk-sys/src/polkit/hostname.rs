//! Pre-authorize one hostnamed action on the exact connection that will
//! request it. No caller-selected subject, policy action or command line.
//! A dismissed, failed or timed-out check never sends a hostname change.
//! hostnamed still enforces its own policy non-interactively after revalidation.

use super::PkexecError;
use std::{collections::HashMap, time::Duration};
use zbus::{Connection, Variant};

const NAME: &str = "org.freedesktop.PolicyKit1";
const PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";
const ACTION: &str = "org.freedesktop.hostname1.set-static-hostname";
const ALLOW_INTERACTION: u32 = 1;
const TIMEOUT: Duration = Duration::from_secs(75);

type Subject<'a> = (&'static str, HashMap<&'static str, Variant<'a>>);
type Check<'a> = (
    Subject<'a>,
    &'static str,
    HashMap<&'static str, &'static str>,
    u32,
    &'static str,
);
type Answer = (bool, bool, HashMap<String, String>);

fn request(name: &str) -> Check<'_> {
    // A numeric PID could be recycled. This bus connection's unique name
    // binds both the authorization and the subsequent SetStaticHostname.
    (
        (
            "system-bus-name",
            HashMap::from([("name", Variant::from(name))]),
        ),
        ACTION,
        HashMap::new(),
        ALLOW_INTERACTION,
        "",
    )
}

fn denied() -> PkexecError {
    PkexecError::AuthOrExecFailed("hostname-authorization".into())
}

fn decision((granted, challenge, details): Answer) -> Result<(), PkexecError> {
    if details
        .get("polkit.dismissed")
        .is_some_and(|v| !v.is_empty())
    {
        return Err(PkexecError::Dismissed);
    }
    if !granted || challenge {
        return Err(denied());
    }
    Ok(())
}

pub(crate) async fn authorize_hostname(conn: &Connection) -> Result<(), PkexecError> {
    let subject = conn.unique_name().ok_or_else(denied)?;
    let body = request(subject.as_str());
    let reply = tokio::time::timeout(
        TIMEOUT,
        conn.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "CheckAuthorization",
            &body,
        ),
    )
    .await
    .map_err(|_| PkexecError::TimedOut {
        timeout_secs: TIMEOUT.as_secs(),
        label: "hostname".into(),
    })?
    .map_err(|error| match error {
        zbus::Error::MethodError(name, ..)
            if name.as_str() == "org.freedesktop.PolicyKit1.Error.Cancelled" =>
        {
            PkexecError::Dismissed
        }
        _ => denied(),
    })?;
    decision(reply.body().deserialize().map_err(|_| denied())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Message;

    #[test]
    fn authorization_has_one_fixed_action_and_an_exact_bus_subject() {
        let body = request(":1.95");
        let message = Message::method_call(PATH, "CheckAuthorization")
            .build(&body)
            .unwrap();
        let body = message.body();
        type Decoded<'a> = (
            (&'a str, HashMap<&'a str, Variant<'a>>),
            &'a str,
            HashMap<&'a str, &'a str>,
            u32,
            &'a str,
        );
        let ((kind, mut subject), action, details, flags, cancel): Decoded<'_> =
            body.deserialize().unwrap();
        assert_eq!(
            (kind, action, flags, cancel),
            ("system-bus-name", ACTION, 1, "")
        );
        assert!(details.is_empty());
        assert_eq!(subject.len(), 1);
        let name = subject.remove("name").unwrap();
        assert_eq!(<&str>::try_from(&name).unwrap(), ":1.95");
    }

    #[test]
    fn success_is_explicit_and_even_a_contradictory_dismissal_cannot_commit() {
        let dismissed = HashMap::from([("polkit.dismissed".into(), "true".into())]);
        for granted in [true, false] {
            assert!(matches!(
                decision((granted, false, dismissed.clone())),
                Err(PkexecError::Dismissed)
            ));
            assert!(decision((granted, true, HashMap::new())).is_err());
            assert_eq!(decision((granted, false, HashMap::new())).is_ok(), granted);
        }
        // PolicyKit returns one (bba{ss}) structure, not three separate
        // arguments. Verify the actual zbus wire shape without a live bus.
        let answer: Answer = (true, false, HashMap::new());
        let msg = Message::method_call(PATH, "Fixture")
            .build(&(answer.clone(),))
            .unwrap();
        assert_eq!(msg.body().deserialize::<Answer>().unwrap(), answer);
    }
}
