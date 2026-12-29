//! Standard systemd timedated SetTimezone transaction. The system service
//! owns Polkit authorization and atomic replacement. Compare the reviewed
//! link immediately before dispatch, then always inspect the host again,
//! including after a lost reply. Never issue automatic retries.

use std::time::Duration;

use super::{
    SystemTimezone,
    files::{ZoneFiles, identifier},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimezoneError {
    Busy,
    Invalid,
    Protected,
    Conflict,
    Cancelled,
    Unauthorized,
    AuthenticationFailed,
    Unavailable,
    Failed,
    Timeout,
    Unconfirmed,
}

fn classify(name: &str) -> TimezoneError {
    match name {
        "org.freedesktop.PolicyKit1.Error.Cancelled" => TimezoneError::Cancelled,
        // Some timedated versions collapse cancellation, authentication
        // failure and refusal to AccessDenied. Never claim to distinguish
        // those cases by inspecting localized or attacker-controlled detail.
        "org.freedesktop.PolicyKit1.Error.NotAuthorized"
        | "org.freedesktop.DBus.Error.AccessDenied"
        | "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired" => {
            TimezoneError::Unauthorized
        }
        "org.freedesktop.DBus.Error.AuthFailed" => TimezoneError::AuthenticationFailed,
        "org.freedesktop.DBus.Error.NameHasNoOwner"
        | "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.UnknownMethod" => TimezoneError::Unavailable,
        "org.freedesktop.DBus.Error.NoReply" | "org.freedesktop.DBus.Error.Timeout" => {
            TimezoneError::Timeout
        }
        "org.freedesktop.DBus.Error.InvalidArgs" => TimezoneError::Invalid,
        _ => TimezoneError::Failed,
    }
}

async fn timedated(target: String) -> Result<(), TimezoneError> {
    let result = tokio::time::timeout(Duration::from_secs(75), async {
        use crate::system_identity::timedated::{self, Activation};
        let client = timedated::proxy(Activation::Requested)
            .await
            .map_err(|_| TimezoneError::Unavailable)?;
        client
            .call_with_flags::<_, _, ()>(
                "SetTimezone",
                zbus::proxy::MethodFlags::NO_AUTO_START,
                &(target.as_str(), true),
            )
            .await
            .map_err(|error| match error {
                zbus::Error::MethodError(name, ..) => classify(name.as_str()),
                _ => TimezoneError::Unconfirmed,
            })?
            .ok_or(TimezoneError::Unconfirmed)
    })
    .await;
    result.unwrap_or(Err(TimezoneError::Timeout))
}

impl SystemTimezone {
    pub async fn change(&self, target: &str) -> Result<Self, TimezoneError> {
        self.change_with(ZoneFiles::system(), target, timedated)
            .await
    }

    async fn change_with<F, Fut>(
        &self,
        files: ZoneFiles,
        target: &str,
        send: F,
    ) -> Result<Self, TimezoneError>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = Result<(), TimezoneError>>,
    {
        use TimezoneError::*;
        if !self.can_change() {
            return Err(Protected);
        }
        let name = identifier(target).ok_or(Invalid)?.to_owned();
        let expected = self.clone();
        let (files, name) = tokio::task::spawn_blocking(move || {
            // Require both zones to be available so the old setting is
            // a usable inverse. A missing /etc/localtime means UTC.
            if !files.valid(&name) || !expected.name().is_some_and(|n| files.valid(n)) {
                return Err(Invalid);
            }
            if files.observe() != expected {
                return Err(Conflict);
            }
            Ok((files, name))
        })
        .await
        .map_err(|_| Unavailable)??;
        if self.name() == Some(&name) {
            return Ok(self.clone());
        }

        // No read-then-set D-Bus primitive exists. A different administrator
        // may still act during the prompt. Report uncertainty rather than
        // silently overwriting an unexpected outcome with a retry/rollback.
        let response = send(name.clone()).await;
        let fresh = tokio::task::spawn_blocking(move || files.observe())
            .await
            .map_err(|_| Unconfirmed)?;
        match response {
            Ok(()) if fresh.can_change() && fresh.name() == Some(&name) => Ok(fresh),
            Err(error) if &fresh == self => Err(error),
            _ => Err(Unconfirmed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;
    use std::cell::Cell;

    #[test]
    fn explicit_cancel_is_distinct_from_denial_failure_and_missing_service() {
        use TimezoneError::*;
        for (name, expected) in [
            ("org.freedesktop.PolicyKit1.Error.Cancelled", Cancelled),
            ("org.freedesktop.DBus.Error.AccessDenied", Unauthorized),
            (
                "org.freedesktop.DBus.Error.AuthFailed",
                AuthenticationFailed,
            ),
            ("org.freedesktop.DBus.Error.ServiceUnknown", Unavailable),
            ("org.freedesktop.DBus.Error.NoReply", Timeout),
            (
                "malicious\norg.freedesktop.PolicyKit1.Error.Cancelled",
                Failed,
            ),
        ] {
            assert_eq!(classify(name), expected);
        }
    }

    #[tokio::test]
    async fn validation_and_stale_review_never_reach_the_sender() {
        let item = Fixture::new();
        item.link("UTC");
        let initial = item.files().observe();
        for invalid in [
            "",
            "UTC\n",
            "../escape",
            "UTC\0",
            "/UTC",
            "No/Zone",
            &"你".repeat(80),
        ] {
            let r = initial
                .change_with(item.files(), invalid, |_| async {
                    panic!("blocked target")
                })
                .await;
            assert_eq!(r, Err(TimezoneError::Invalid));
        }
        assert_eq!(
            initial
                .change_with(item.files(), "UTC", |_| async { panic!("no-op") })
                .await
                .unwrap(),
            initial
        );
        item.link("UTC");
        let r = initial
            .change_with(item.files(), "Region/City", |_| async { panic!("stale") })
            .await;
        assert_eq!(r, Err(TimezoneError::Conflict));
        item.copy("UTC", "UTC");
        let copy = item.files().observe();
        assert_eq!(
            copy.change_with(item.files(), "Region/City", |_| async { panic!("copy") })
                .await,
            Err(TimezoneError::Protected)
        );
    }

    #[tokio::test]
    async fn only_verified_results_allow_a_reverse_change() {
        let item = Fixture::new();
        item.link("UTC");
        let initial = item.files().observe();
        let calls = Cell::new(0);
        let send = |name: String| {
            let item = &item;
            let calls = &calls;
            async move {
                calls.set(calls.get() + 1);
                item.link(&name);
                Ok(())
            }
        };
        let saved = initial
            .change_with(item.files(), "Region/City", send)
            .await
            .unwrap();
        assert_eq!(saved.name(), Some("Region/City"));
        let undone = saved
            .change_with(item.files(), initial.name().unwrap(), send)
            .await
            .unwrap();
        assert_eq!(undone.name(), Some("UTC"));
        assert_eq!(calls.get(), 2);
    }

    #[tokio::test]
    async fn acknowledged_but_unchanged_and_timeout_after_write_are_unconfirmed() {
        use TimezoneError::*;
        let item = Fixture::new();
        item.link("UTC");
        let initial = item.files().observe();
        for error in [Cancelled, Unauthorized, Failed, Timeout] {
            let result = initial
                .change_with(item.files(), "Region/City", |_| async { Err(error) })
                .await;
            assert_eq!(result, Err(error));
        }
        let result = initial
            .change_with(item.files(), "Region/City", |_| async { Ok(()) })
            .await;
        assert_eq!(result, Err(Unconfirmed));
        let result = initial
            .change_with(item.files(), "Region/City", |_| async {
                item.link("Region/City");
                Err(Timeout)
            })
            .await;
        assert_eq!(result, Err(Unconfirmed));
        assert_eq!(item.files().observe().name(), Some("Region/City"));
    }
}
