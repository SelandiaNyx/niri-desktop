//! Test the visible choices and destructive-action wording without reading
//! host storage or running an authorization agent.
use super::*;
use niridesk_sys::system_ops::storage_and_packages::system_cleanup::Outcome;

#[test]
fn previews_and_receipts_distinguish_archived_size_from_removed_files() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for kind in [Kind::Packages, Kind::Journals] {
            for i in 0..3 {
                let policy = kind.policy(i).unwrap();
                let summary = copy::preview(loc, policy, 37, 4 * 1024 * 1024);
                assert!(summary.contains("37"));
                assert!(!summary.contains('{'));
                assert_eq!(
                    niridesk_design::contains_cjk(&summary),
                    loc == UiLocale::ZhCn
                );
            }
            assert!(kind.policy(3).is_none());
            assert!(kind.policy(u32::MAX).is_none());
        }
        for issue in [
            Issue::NoCandidates,
            Issue::NoJournal,
            Issue::ToolMissing,
            Issue::Stale,
            Issue::OtherVolume,
            Issue::Authorization,
            Issue::Cancelled,
            Issue::Unavailable,
            Issue::Unconfirmed,
            Issue::Timeout,
        ] {
            assert_eq!(
                niridesk_design::contains_cjk(copy::issue(loc, issue)),
                loc == UiLocale::ZhCn
            );
        }
        let kept = copy::outcome(
            loc,
            Outcome {
                removed_files: 0,
                removed_bytes: 0,
            },
        );
        assert!(kept.contains(tr(loc, "预览", "preview")));
        let result = copy::outcome(
            loc,
            Outcome {
                removed_files: 23,
                removed_bytes: 109991,
            },
        );
        assert!(result.contains("23"));
        assert!(result.contains(tr(loc, "预览", "preview")));
        assert!(!result.contains('{'));
    }
}
