//! Explicit security-device inspection for the passkey card. Refreshes
//! can supersede a confirmation or an in-flight result, but never inherit its
//! authority to start a fingerprint service. The device row is the only UI
//! rebuilt by an inspection, preserving open lists and unsaved settings.

use super::{PasskeyUiSnapshot, append_posture_grid};
use crate::{
    domains::{DomainCoordinator, clear_box_children, confirm_action},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::passkey::inspect_passkey_security_status;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Default)]
pub(super) struct Gate {
    revision: Cell<u64>,
    busy: Cell<bool>,
}

impl Gate {
    pub(super) fn begin_refresh(&self, read_only: bool) -> Option<u64> {
        if read_only {
            return None;
        }
        let next = self.revision.get().checked_add(1)?;
        self.revision.set(next);
        self.busy.set(true);
        Some(next)
    }

    fn begin_inspection(&self, observed: u64, read_only: bool) -> Option<u64> {
        if self.busy.get() || observed != self.revision.get() || observed == 0 {
            return None;
        }
        self.begin_refresh(read_only)
    }

    pub(super) fn finish(&self, ticket: u64) -> bool {
        self.revision.get() == ticket && self.busy.replace(false)
    }
}

pub(super) fn wire(
    button: &gtk4::Button,
    host: &gtk4::Box,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    gate: Rc<Gate>,
    snapshot: Rc<RefCell<PasskeyUiSnapshot>>,
) {
    let host = host.downgrade();
    let runtime = runtime.clone();
    let coord = coord.clone();
    let generation = coord.generation();
    button.connect_clicked(move |button| {
        if runtime.read_only_mode || !button.is_mapped() || !button.is_sensitive() { return; }
        let observed = gate.revision.get();
        let gate = gate.clone();
        let anchor = button.downgrade();
        let host = host.clone();
        let snapshot = snapshot.clone();
        let rt = runtime.clone();
        let cd = coord.clone();
        confirm_action(
            Some(button),
            tr(loc, "检查安全设备？", "Check security devices?"),
            tr(
                loc,
                "检查安全硬件和已运行的密钥环锁定状态。可能启动本机指纹服务，统计当前账户在默认设备上的指纹录入数量。不会采集指纹、解锁密钥环或读取密钥。",
                "Check security hardware and the lock status of a running keyring. This may start \
                 the local fingerprint service to count your enrollments on the default reader. \
                 No fingerprints are scanned, keyrings unlocked or keys read.",
            ),
            tr(loc, "检查", "Check"),
            move || {
                let Some(button) = anchor.upgrade().filter(|b| b.is_mapped() && b.is_sensitive()) else { return; };
                if cd.generation() != generation || host.upgrade().is_none() {return;}
                let Some(ticket) = gate.begin_inspection(observed,rt.read_only_mode) else {return;};
                button.set_sensitive(false);
                button.set_label(tr(loc,"检查中…","Checking…"));
                cd.spawn_scoped(&rt,inspect_passkey_security_status(),move |status| {
                    if !gate.finish(ticket) {return;}
                    if let Some(button) = anchor.upgrade() {
                        button.set_label(tr(loc,"检查设备","Check devices"));
                        button.set_sensitive(true);
                    }
                    if let Some(host) = host.upgrade() {
                        snapshot.borrow_mut().status = Some(status);
                        clear_box_children(&host);
                        append_posture_grid(&host,&snapshot.borrow(),loc);
                    }
                });
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::super::posture_and_settings::posture_text;
    use super::*;
    use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
    use niridesk_sys::passkey::{
        FingerprintStatus, KeyringStatus, PasskeySecurityStatus, SecurityDevices,
    };

    #[test]
    fn preview_old_dialog_and_reentrant_check_cannot_request_a_probe() {
        let gate = Gate::default();
        assert_eq!(gate.begin_refresh(true), None);
        assert_eq!(gate.begin_inspection(0, false), None);
        let first = gate.begin_refresh(false).unwrap();
        assert_eq!(gate.begin_inspection(first, false), None);
        assert!(gate.finish(first));
        assert_eq!(gate.begin_inspection(first, true), None);
        let manual = gate.begin_inspection(first, false).unwrap();
        assert_eq!(gate.begin_inspection(manual, false), None);
        let newer = gate.begin_refresh(false).unwrap();
        assert!(!gate.finish(manual));
        assert!(gate.finish(newer));
        assert!(!gate.finish(newer));
        assert_eq!(gate.begin_inspection(first, false), None);
        assert!(gate.begin_inspection(newer, false).is_some());
    }

    #[test]
    fn enrollment_and_device_counts_require_evidence_in_both_languages() {
        for (locale, design) in [
            (UiLocale::ZhCn, DesignLocale::ZhCn),
            (UiLocale::EnUs, DesignLocale::EnUs),
        ] {
            for status in [
                None,
                Some(PasskeySecurityStatus::default()),
                Some(PasskeySecurityStatus {
                    keyring: KeyringStatus::Stopped,
                    fingerprints: FingerprintStatus::Running,
                    devices: None,
                }),
                Some(PasskeySecurityStatus {
                    keyring: KeyringStatus::Locked,
                    fingerprints: FingerprintStatus::NoReader,
                    devices: Some(SecurityDevices::default()),
                }),
            ] {
                for (title, note) in posture_text(status, locale) {
                    assert_ne!(title, "0");
                    assert_eq!(validate_single_language_copy(design, &title), Ok(()));
                    assert_eq!(validate_single_language_copy(design, &note), Ok(()));
                }
            }
            let checked = posture_text(
                Some(PasskeySecurityStatus {
                    keyring: KeyringStatus::Unlocked,
                    fingerprints: FingerprintStatus::Count(0),
                    devices: Some(SecurityDevices {
                        detected_keys: Some(2),
                        ..Default::default()
                    }),
                }),
                locale,
            );
            assert_eq!(checked[1].0, "2");
            assert_eq!(checked[2].0, "0");
        }
    }
}
