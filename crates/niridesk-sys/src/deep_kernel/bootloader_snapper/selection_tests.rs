//! No live probes. A read-only observation may never promote a visible
//! ID to a privileged request. Indeterminate command results are errors.
use super::*;

#[tokio::test]
async fn passive_rows_cannot_be_promoted_to_a_target_or_inverse() {
    let status = BootKernelStatus {
        bootloader: BootloaderKind::Unknown,
        running_kernel: String::new(),
        cmdline: String::new(),
        installed_kernels: vec![InstalledKernelEntry {
            id: "linux.conf".into(),
            display_name: "Arch".into(),
            vmlinuz_path: "/synthetic/test".into(),
            is_running: false,
            is_default: true,
        }],
        grub_default_entry: None,
        snapper_available: false,
        snapper_configs: vec![],
    };
    for cause in [
        Grub(GrubSelection::Saved),
        NoHelper,
        NoBackup,
        Evidence(boot::Issue::Default),
    ] {
        let menu = BootMenu {
            status: status.clone(),
            control: Err(cause),
        };
        assert!(!menu.can_undo());
        assert_eq!(menu.issue(), Some(cause));
        assert_eq!(menu.prepare("linux.conf").await.err(), Some(cause));
        assert_eq!(menu.prepare_undo().await.err(), Some(cause));
    }
}

#[test]
fn denial_cancellation_stale_proof_and_uncertain_command_are_distinct() {
    assert_eq!(authorization(PkexecError::NotFound), NoHelper);
    assert_eq!(authorization(PkexecError::Dismissed), Cancelled);
    assert_eq!(
        authorization(PkexecError::AuthOrExecFailed("private".into())),
        Denied
    );
    for (code, result) in [
        (2, Unavailable),
        (4, Changed),
        (5, Denied),
        (3, Unconfirmed),
        (1, Unconfirmed),
        (-1, Unconfirmed),
    ] {
        assert_eq!(
            authorization(PkexecError::CommandFailed {
                code,
                detail: "private".into()
            }),
            result
        );
    }
    assert_eq!(
        authorization(PkexecError::TimedOut {
            timeout_secs: 90,
            label: "fixture".into()
        }),
        Unconfirmed
    );
    assert_eq!(
        authorization(PkexecError::Io(ErrorKind::InvalidData.into())),
        Unconfirmed
    );
}
