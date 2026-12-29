//! Synthetic service observations only. These tests never contact D-Bus,
//! inspect real PAM files, launch a provider or touch a keyring.

use super::*;
use crate::passkey::hw_probe::{LOGIN_COLLECTION_PATH, LoginCollection};
use crate::system_ops::PamRuleState;

#[test]
fn classifies_all_six_keyring_states_and_truth_table_boundaries() {
    let all_states = [
        KeyringUnlockState::NotInstalled,
        KeyringUnlockState::ServiceInactive,
        KeyringUnlockState::LoginCollectionMissing,
        KeyringUnlockState::Locked,
        KeyringUnlockState::Unlocked,
        KeyringUnlockState::Indeterminate,
    ];
    assert_eq!(
        KeyringUnlockState::default(),
        KeyringUnlockState::Indeterminate
    );

    // Every state produces pure single-language zh_CN / en_US labels and snake_case serde roundtrip.
    for state in all_states {
        let zh = state.short_label(true);
        let en = state.short_label(false);
        assert!(!zh.is_empty() && !en.is_empty());
        assert!(
            !zh.bytes().any(|b| b.is_ascii_alphabetic()),
            "mixed Latin in zh label: {zh}"
        );
        assert!(
            !en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "mixed CJK in en label: {en}"
        );
        let json = serde_json::to_string(&state).expect("serialize state");
        let back: KeyringUnlockState = serde_json::from_str(&json).expect("deserialize state");
        assert_eq!(back, state);
    }

    // D-Bus disconnected: no provider state can be inferred.
    for (daemon, pam, expected) in [
        (false, false, KeyringUnlockState::Indeterminate),
        (true, false, KeyringUnlockState::Indeterminate),
        (false, true, KeyringUnlockState::Indeterminate),
        (true, true, KeyringUnlockState::Indeterminate),
    ] {
        assert_eq!(
            classify_keyring_state(daemon, pam, false, None, None, None),
            expected
        );
    }

    // D-Bus connected, no owner: NotInstalled iff both absent, else ServiceInactive.
    for (daemon, pam, expected) in [
        (false, false, KeyringUnlockState::NotInstalled),
        (true, false, KeyringUnlockState::ServiceInactive),
        (false, true, KeyringUnlockState::ServiceInactive),
        (true, true, KeyringUnlockState::ServiceInactive),
    ] {
        assert_eq!(
            classify_keyring_state(daemon, pam, true, Some(false), None, None),
            expected
        );
    }

    // Owner indeterminate (`None`) always yields Indeterminate even if nothing is installed.
    assert_eq!(
        classify_keyring_state(false, false, true, None, None, None),
        KeyringUnlockState::Indeterminate
    );

    // Contradictory evidence must not imply a collection needs creating.
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(None), None),
        KeyringUnlockState::LoginCollectionMissing
    );
    // Owner active: covers collection resolution & lock-bit combinations.
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), None, None),
        KeyringUnlockState::Indeterminate
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(None), Some(true)),
        KeyringUnlockState::Indeterminate
    );
    assert_eq!(
        classify_keyring_state(
            true,
            true,
            true,
            Some(true),
            Some(Some(LOGIN_COLLECTION_PATH)),
            Some(true)
        ),
        KeyringUnlockState::Locked
    );
    assert_eq!(
        classify_keyring_state(
            true,
            true,
            true,
            Some(true),
            Some(Some(LOGIN_COLLECTION_PATH)),
            Some(false)
        ),
        KeyringUnlockState::Unlocked
    );
    assert_eq!(
        classify_keyring_state(
            true,
            true,
            true,
            Some(true),
            Some(Some(LOGIN_COLLECTION_PATH)),
            None
        ),
        KeyringUnlockState::Indeterminate
    );
}

#[test]
fn mutable_alias_never_implies_login_collection_unlocked() {
    let alias = "/org/freedesktop/secrets/collection/custom";
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(Some(alias)), Some(false)),
        KeyringUnlockState::Indeterminate
    );
    let inspect = |file, observed| probe::report(true, KeyringPamStatus::default(), file, observed);
    assert_eq!(
        inspect(true, Ok(LoginCollection::Missing)).state,
        KeyringUnlockState::Indeterminate
    );
    assert_eq!(
        inspect(false, Ok(LoginCollection::Missing)).state,
        KeyringUnlockState::LoginCollectionMissing
    );
    assert_eq!(
        inspect(false, Err(())).state,
        KeyringUnlockState::Indeterminate
    );
    let report = inspect(false, Ok(LoginCollection::Present { locked: false }));
    assert_eq!(report.state, KeyringUnlockState::Unlocked);
    assert_eq!(
        report.login_collection_path.as_deref(),
        Some(LOGIN_COLLECTION_PATH)
    );
}

#[test]
fn obsolete_ready_flags_do_not_predict_login_or_isolation() {
    let pam: KeyringPamStatus =
        serde_json::from_str(r#"{"greetd_auth_configured":true,"greeter_pam_isolated":true}"#)
            .unwrap();
    assert_eq!(pam.login_auth, PamRuleState::Unknown);
    assert_eq!(pam.greeter_session, PamRuleState::Unknown);
    let pam = KeyringPamStatus {
        password: PamRuleState::Includes,
        ..pam
    };
    let report = probe::report(
        true,
        pam,
        true,
        Ok(LoginCollection::Present { locked: true }),
    );
    assert_eq!(report.pam.password, PamRuleState::Includes);
    assert_eq!(report.state, KeyringUnlockState::Locked);
}
