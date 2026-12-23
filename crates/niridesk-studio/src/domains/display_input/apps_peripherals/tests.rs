//! Unit tests for `display_input::apps_peripherals`.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, BatteryStatus, HidrawDeviceInfo, KnownDriver, RgbError, RgbMode};
use niridesk_sys::ExtendedMimeRole;

use super::default_apps::extended_mime_role_copy;
use super::rgb_helpers::{
    format_ene_status_badge, format_idle_sleep_label, format_razer_battery_badge,
    format_razer_status_badge, format_rgb_error_copy, format_rgb_mode_label,
    format_rgb_summary_badge, razer_udev_permission_hint, select_ene_argb_device,
    select_razer_control_device,
};
use crate::domains::BadgeKind;


    #[test]
    fn extended_mime_role_copy_passes_single_language_validation() {
        for loc in UiLocale::ALL {
            for role in ExtendedMimeRole::ALL {
                let (title, sub, _icon) = extended_mime_role_copy(role, loc);
                assert_eq!(validate_single_language_copy(loc, title), Ok(()));
                assert_eq!(validate_single_language_copy(loc, sub), Ok(()));
            }
        }
    }

    #[test]
    fn hardware_rgb_badges_errors_and_device_selection_obey_single_language_copy() {
        let mk_dev = |name: &str,
                      driver: KnownDriver,
                      is_ctrl: bool,
                      status: AccessStatus|
         -> HidrawDeviceInfo {
            HidrawDeviceInfo {
                hidraw_name: name.into(),
                dev_path: PathBuf::from(format!("/dev/{name}")),
                sysfs_path: PathBuf::from(format!("/sys/class/hidraw/{name}")),
                bus_type: 3,
                vendor_id: 0,
                product_id: 0,
                vid_pid: "0000:0000".into(),
                kernel_driver: Some("hid-generic".into()),
                hid_name: None,
                hid_phys: None,
                hid_uniq: None,
                modalias: None,
                usb_manufacturer: None,
                usb_product: None,
                interface_number: Some(0),
                interface_class: None,
                interface_subclass: None,
                interface_protocol: None,
                permissions: niridesk_rgb::DevicePermissions {
                    mode_octal: Some("0600".into()),
                    has_posix_acl: status == AccessStatus::ReadWrite,
                    readable: status != AccessStatus::RootOnlyNeedsUdev
                        && status != AccessStatus::MissingNode,
                    writable: status == AccessStatus::ReadWrite,
                    status,
                },
                ioctl_info: None,
                report_descriptor: None,
                driver,
                is_control_interface: is_ctrl,
                notes: None,
            }
        };

        let ene_rw = mk_dev("hidraw5", KnownDriver::EneMsArgb, true, AccessStatus::ReadWrite);
        let ene_udev = mk_dev(
            "hidraw5",
            KnownDriver::EneMsArgb,
            true,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_aux = mk_dev(
            "hidraw8",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            false,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_udev = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_rw = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::ReadWrite,
        );
        let razer_ro = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::ReadOnly,
        );
        let maxsun = mk_dev(
            "hidraw3",
            KnownDriver::MaxsunCompanionHid,
            false,
            AccessStatus::RootOnlyNeedsUdev,
        );

        let probed = vec![maxsun, ene_rw.clone(), razer_aux, razer_udev.clone()];
        assert_eq!(
            select_ene_argb_device(&probed).map(|d| d.hidraw_name.as_str()),
            Some("hidraw5")
        );
        assert_eq!(
            select_razer_control_device(&probed).map(|d| d.hidraw_name.as_str()),
            Some("hidraw7")
        );

        let sample_errors = [
            RgbError::PermissionDenied {
                path: PathBuf::from("/dev/hidraw7"),
            },
            RgbError::DeviceNotFound("missing".into()),
            RgbError::RazerBusy { attempts: 5 },
            RgbError::Timeout { timeout_ms: 500 },
            RgbError::UnsupportedPollingRate(250),
            RgbError::Cli("join error".into()),
        ];

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };

            for devs_opt in [None, Some(probed.as_slice()), Some(&[][..])] {
                let (_k, txt) = format_rgb_summary_badge(devs_opt, loc);
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            for ene_opt in [Some(&ene_rw), Some(&ene_udev), None] {
                let (_k, txt, tip) = format_ene_status_badge(ene_opt, loc);
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &txt), Ok(()));
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &tip), Ok(()));
            }
            for rz_opt in [Some(&razer_rw), Some(&razer_udev), Some(&razer_ro), None] {
                let (k, txt, tip) = format_razer_status_badge(rz_opt, loc);
                if matches!(
                    rz_opt.map(|d| d.permissions.status),
                    Some(AccessStatus::RootOnlyNeedsUdev)
                ) {
                    assert_eq!(k, BadgeKind::Warn);
                    assert!(txt.contains("65-niridesk-rgb.rules"));
                }
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &txt), Ok(()));
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &tip), Ok(()));
            }
            for (batt, acc) in [
                (
                    Some(BatteryStatus {
                        raw_level: 210,
                        percent: 82,
                        charging: true,
                    }),
                    Some(AccessStatus::ReadWrite),
                ),
                (
                    Some(BatteryStatus {
                        raw_level: 20,
                        percent: 8,
                        charging: false,
                    }),
                    Some(AccessStatus::ReadWrite),
                ),
                (None, Some(AccessStatus::RootOnlyNeedsUdev)),
                (None, Some(AccessStatus::ReadWrite)),
                (None, None),
            ] {
                let (_k, txt) = format_razer_battery_badge(batt, acc, loc);
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, razer_udev_permission_hint(loc)),
                Ok(())
            );
            for secs in [60, 150, 300, 900] {
                let txt = format_idle_sleep_label(secs, loc);
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            for mode in [RgbMode::Static, RgbMode::Breath, RgbMode::Off] {
                let txt = format_rgb_mode_label(mode, loc);
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, txt), Ok(()));
            }
            for err in &sample_errors {
                let txt = format_rgb_error_copy(err, loc);
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
        }
    }
