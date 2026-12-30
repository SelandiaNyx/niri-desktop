//! Non-privileged policy checks. No host journal, package cache or authorization calls.
use super::*;

#[tokio::test]
async fn unreviewable_policies_fail_before_probing_the_host() {
    for policy in [
        Policy::Packages(0),
        Policy::Packages(1),
        Policy::Packages(99),
        Policy::Journals(0),
        Policy::Journals(1),
        Policy::Journals(u16::MAX),
    ] {
        assert!(matches!(policy.review().await, Err(Issue::Unavailable)));
    }
}
#[test]
fn cancellation_is_distinct_from_failure_and_unknown_final_state() {
    for (status, expected) in [
        (126, Issue::Cancelled),
        (127, Issue::Authorization),
        (1, Issue::Unconfirmed),
    ] {
        let issue = PackageError::from(polkit::PkexecError::from_exit(status, "")).into();
        assert_eq!(expected, issue);
    }
}
