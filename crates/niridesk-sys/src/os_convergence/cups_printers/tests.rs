//! Only fixed categories cross the GUI boundary. Unrecognized exits,
//! transport failure and timeout cannot prove a rejected write.

use super::*;
use crate::polkit::PkexecError;

#[test]
fn printing_distinguishes_cancellation_rejection_and_uncertain_outcomes() {
    for (code, expected) in [
        (126, PrintError::Dismissed),
        (127, PrintError::Authorization),
        (2, CupsIssue::Unsupported.into()),
        (4, CupsIssue::Changed.into()),
        (5, CupsIssue::Denied.into()),
        (6, CupsIssue::Timeout.into()),
        (1, CupsIssue::Unverified.into()),
    ] {
        let issue = client::classify(PkexecError::from_exit(code, "private diagnostic"));
        assert_eq!(issue, expected);
        assert!(!format!("{issue:?}").contains("private"));
    }
    assert_eq!(
        client::classify(PkexecError::NotFound),
        PrintError::MissingHelper
    );
    assert_eq!(
        client::classify(PkexecError::TimedOut {
            timeout_secs: 1,
            label: "private".into()
        }),
        CupsIssue::Unverified.into()
    );
}
