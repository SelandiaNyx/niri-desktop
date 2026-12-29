//! Local account and fingerprint policy invariants. The language and
//! console document fixtures live with the regional configuration editor.
use super::{FprintdPosture, MANAGED_DESKTOP_GROUPS, ManagedUserAccount};
use crate::system_ops::PamRuleState;

const fn const_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[test]
fn managed_desktop_groups_invariants_const() {
    const {
        assert!(!MANAGED_DESKTOP_GROUPS.is_empty());
        let mut has_wheel = false;
        let mut i = 0;
        while i < MANAGED_DESKTOP_GROUPS.len() {
            let g = MANAGED_DESKTOP_GROUPS[i];
            let gb = g.as_bytes();
            assert!(!gb.is_empty() && gb.len() <= 32);
            if const_str_eq(g, "wheel") {
                has_wheel = true;
            }
            let mut k = 0;
            while k < gb.len() {
                let b = gb[k];
                assert!(b.is_ascii_lowercase() || b.is_ascii_digit());
                k += 1;
            }
            let mut j = i + 1;
            while j < MANAGED_DESKTOP_GROUPS.len() {
                assert!(!const_str_eq(g, MANAGED_DESKTOP_GROUPS[j]));
                j += 1;
            }
            i += 1;
        }
        assert!(has_wheel);
    }
}

// Local account policy, identity and rollback tests are next to the
// implementation in users_groups/tests.rs. No host NSS calls are needed.

#[test]
fn serde_roundtrip_and_regular_users_invariants() {
    let posture = FprintdPosture {
        fingerprint: crate::passkey::FingerprintStatus::Count(1),
        pam_module_installed: true,
        lock: PamRuleState::Direct,
        greetd: PamRuleState::Includes,
        polkit: PamRuleState::EarlySuccess,
    };
    let p_json = serde_json::to_string(&posture).unwrap();
    assert_eq!(
        serde_json::from_str::<FprintdPosture>(&p_json).unwrap(),
        posture
    );
    assert_eq!(
        serde_json::from_str::<FprintdPosture>(
            &serde_json::to_string(&FprintdPosture::default()).unwrap()
        )
        .unwrap(),
        FprintdPosture::default()
    );

    let account = ManagedUserAccount {
        username: "alice".to_string(),
        uid: 1000,
        gid: 1000,
        gecos: "Alice".to_string(),
        home: "/var/empty".to_string(),
        shell: "/bin/sh".to_string(),
        groups: vec!["video".to_string(), "wheel".to_string()],
    };
    let a_json = serde_json::to_string(&account).unwrap();
    assert_eq!(
        serde_json::from_str::<ManagedUserAccount>(&a_json).unwrap(),
        account
    );

    let source = niridesk_config::accounts::LocalAccounts::parse(
        "user_b:x:1002:1002::/home/user_b:/bin/sh\nuser_a:x:1001:1001::/home/user_a:/bin/sh\n",
        "user_a:x:1001:\nuser_b:x:1002:\nvideo:x:984:user_a\n",
        "",
        "/bin/sh\n",
        "passwd: files\ngroup: files\n",
    )
    .unwrap();
    let users = source.users();
    assert_eq!(users.len(), 2);
    for pair in users.windows(2) {
        assert!(pair[0].uid <= pair[1].uid);
    }
    for u in users {
        assert!((1000..=60000).contains(&u.uid));
        assert!(!u.username.is_empty());
        assert!(!crate::passkey::has_control_or_bidi(&u.username));
        let mut sorted = u.groups.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(u.groups, sorted);
    }
}
