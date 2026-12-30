//! Passive Quick Deck status and a localized hint for the Studio review.
//! A display name is untrusted user content, never authorization to connect.
//! Only the scan button can request radio activity from this surface.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NetworkStatus, WifiAccessPoint, text_sanitize::sanitize_single_line};

use super::ShellModel;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WifiCache {
    #[default]
    Pending,
    Unavailable,
    StatusOnly,
    NoAdapter,
    Read {
        revision: u64,
        partial: bool,
        scan_allowed: bool,
    },
}

pub(crate) fn wifi_review_label(loc: UiLocale, ssid: &str) -> String {
    let clean = sanitize_single_line(ssid, usize::MAX);
    let hint = tr(loc, "请在设置中重新选择", "Select again in Studio");
    if clean.is_empty() {
        hint.to_owned()
    } else {
        format!("{hint} · {clean}")
    }
}

impl ShellModel {
    pub(crate) fn wifi_scan_revision(&self) -> Option<u64> {
        let WifiCache::Read {
            revision,
            scan_allowed: true,
            ..
        } = self.wifi_cache
        else {
            return None;
        };
        (!self.ephemeral
            && !self.wifi_scanning
            && self
                .network_status
                .as_ref()
                .is_some_and(|s| s.wifi_enabled && s.wifi_hardware_enabled))
        .then_some(revision)
    }

    pub(crate) fn receive_wifi(
        &mut self,
        status: Option<NetworkStatus>,
        access_points: Vec<WifiAccessPoint>,
        cache: WifiCache,
        scan: Option<bool>,
    ) {
        // A passive event queued just before the button click must not
        // release the pending scan. Only the serialized worker can finish it.
        if let Some(completed) = scan {
            self.wifi_scanning = false;
            self.wifi_scan_failed = !completed;
        } else if !self.wifi_scanning {
            self.wifi_scan_failed = false;
        }
        self.network_status = status;
        self.wifi_cache = cache;
        self.wifi_aps = access_points;
    }
}
