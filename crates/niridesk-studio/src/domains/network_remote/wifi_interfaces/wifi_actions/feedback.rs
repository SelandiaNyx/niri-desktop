//! Localized outcomes for the Wi-Fi card. A failed cache refresh after
//! dispatch may not be reported as a definite failure or a safe retry.
//! No service-supplied error text, identifiers or credentials enter here.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::profiles::Issue;

#[derive(Clone, Copy)]
pub(super) enum Done {
    Radio(bool),
    Joined,
    Left,
    Scanned,
    SavedReview,
}

pub(super) fn read_failure(outcome: Option<Result<Done, Issue>>, reason: Issue) -> Issue {
    match outcome {
        Some(Err(why)) => why,
        Some(Ok(Done::Joined | Done::Radio(_))) => Issue::Unverified,
        _ => reason,
    }
}

impl Done {
    pub(super) fn text(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Radio(true) => tr(
                loc,
                "无线开关已开启。如果系统自动连接，需先断开再关闭。",
                "Wi-Fi is on. Disconnect any autoconnection before turning it off.",
            ),
            Self::Radio(false) => tr(loc, "无线开关已关闭并核实。", "Wi-Fi is off and verified."),
            Self::Joined => tr(
                loc,
                "临时连接已激活，尚未验证互联网访问。",
                "Temporary connection active. Internet access has not been tested.",
            ),
            Self::Left => tr(
                loc,
                "已断开并核实临时配置已移除。",
                "Disconnected and verified removal of the temporary profile.",
            ),
            Self::Scanned => tr(loc, "扫描结果已更新。", "Scan results updated."),
            Self::SavedReview => tr(
                loc,
                "此连接使用已保存的配置。结果和撤销见下方的网络配置。",
                "This network uses a saved profile. See Saved Network Profiles below for the result and undo.",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_refresh_preserves_unknown_delivery_and_never_replays_a_success() {
        for cause in [Issue::Unavailable, Issue::Timeout, Issue::Changed] {
            assert_eq!(read_failure(None, cause), cause);
            assert_eq!(read_failure(Some(Ok(Done::Scanned)), cause), cause);
            assert_eq!(read_failure(Some(Err(Issue::Remote)), cause), Issue::Remote);
            for result in [
                Ok(Done::Radio(false)),
                Ok(Done::Joined),
                Err(Issue::Unverified),
            ] {
                assert_eq!(read_failure(Some(result), cause), Issue::Unverified);
            }
        }
    }
}
