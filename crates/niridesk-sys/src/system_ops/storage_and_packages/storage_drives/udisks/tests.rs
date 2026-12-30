//! Isolated synthetic UDisks2 protocol fixture. Uses an explicit, private
//! socket only, never a desktop bus or the system bus. No device is opened.
//! Exercise actual variant types, owner binding and mount option encoding.

use super::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const NAME: &str = "org.niridesk.PrivateStorageFixture";
const NODE: &str = "/org/freedesktop/UDisks2/block_devices/fixture1";
const PARENT: &str = "/org/freedesktop/UDisks2/drives/fixture";
const DEVICE: &str = "/dev/fixture1";
const TARGET: &str = "/run/media/guest/My Disk";

#[derive(Default)]
struct State {
    duplicate: bool,
    protected: bool,
    mounted: bool,
    calls: Vec<String>,
}
type Shared = Arc<Mutex<State>>;
type Map = HashMap<String, OwnedVariant>;

struct Manager(Shared);
#[zbus::interface(name = "org.freedesktop.UDisks2.Manager")]
impl Manager {
    fn resolve_device(&self, mut spec: Map, options: Map) -> Vec<OwnedObjectPath> {
        assert!(options.is_empty());
        assert_eq!(
            String::try_from(spec.remove("path").unwrap()).unwrap(),
            DEVICE
        );
        assert!(spec.is_empty());
        let times = if self.0.lock().unwrap().duplicate {
            2
        } else {
            1
        };
        vec![OwnedObjectPath::try_from(NODE).unwrap(); times]
    }
}

struct Block(Shared);
#[zbus::interface(name = "org.freedesktop.UDisks2.Block")]
impl Block {
    #[zbus(property)]
    fn hint_system(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn hint_ignore(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn id_usage(&self) -> &str {
        "filesystem"
    }
    #[zbus(property)]
    fn device(&self) -> Vec<u8> {
        format!("{DEVICE}\0").into_bytes()
    }
    #[zbus(property)]
    fn device_number(&self) -> u64 {
        123
    }
    #[zbus(property)]
    fn size(&self) -> u64 {
        8192
    }
    #[zbus(property)]
    fn configuration(&self) -> Vec<(String, Map)> {
        if self.0.lock().unwrap().protected {
            vec![("fstab".into(), Map::new())]
        } else {
            vec![]
        }
    }
    #[zbus(property)]
    fn drive(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(PARENT).unwrap()
    }
    #[zbus(property, name = "IdUUID")]
    fn id_uuid(&self) -> &str {
        "ABCD-0012"
    }
    #[zbus(property)]
    fn id_type(&self) -> &str {
        "ext4"
    }
    #[zbus(property)]
    fn id_label(&self) -> &str {
        "My Disk"
    }
    #[zbus(property)]
    fn read_only(&self) -> bool {
        false
    }
}

struct Drive;
#[zbus::interface(name = "org.freedesktop.UDisks2.Drive")]
impl Drive {
    #[zbus(property)]
    fn removable(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn media_removable(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn connection_bus(&self) -> &str {
        "usb"
    }
}

struct Filesystem(Shared);
#[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
impl Filesystem {
    #[zbus(property)]
    fn mount_points(&self) -> Vec<Vec<u8>> {
        if self.0.lock().unwrap().mounted {
            vec![format!("{TARGET}\0").into_bytes()]
        } else {
            vec![]
        }
    }
    fn mount(&self, mut options: Map) -> String {
        let flags = String::try_from(options.remove("options").unwrap()).unwrap();
        assert!(options.is_empty());
        self.0.lock().unwrap().calls.push(flags);
        TARGET.into()
    }
    fn unmount(&self, options: Map) {
        assert!(options.is_empty());
        self.0.lock().unwrap().calls.push("unmount".into());
    }
}

#[tokio::test]
#[ignore = "requires a dedicated private NIRIDESK_STORAGE_TEST_BUS"]
async fn private_storage_single_volume_review_and_guarded_requests() {
    let address = std::env::var("NIRIDESK_STORAGE_TEST_BUS").unwrap();
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    assert!(runtime.starts_with('/') && !runtime.contains([';', ',']));
    assert_eq!(address, format!("unix:path={runtime}/storage-fixture/bus"));
    for bus in ["DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS"] {
        assert!(std::env::var_os(bus).is_none());
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        let state = Shared::default();
        let server = zbus::connection::Builder::address(address.as_str())
            .serve_at(ROOT, Manager(state.clone()))
            .serve_at(NODE, Block(state.clone()))
            .serve_at(NODE, Filesystem(state.clone()))
            .serve_at(PARENT, Drive)
            .build()
            .await
            .unwrap();
        server.request_name(NAME).await.unwrap();
        let client = zbus::connection::Builder::address(address.as_str())
            .build()
            .await
            .unwrap();
        let peer = Service::existing(&client, NAME).await.unwrap();
        let manager = peer.proxy(ROOT, MANAGER).await.unwrap();
        let inspect = || metadata(&peer, &manager, DEVICE, 123, 8192, None);
        let proof = inspect().await.unwrap();
        assert_eq!(proof.object.as_str(), NODE);
        assert_eq!(proof.uuid, "ABCD-0012");
        assert_eq!(proof.label, "My Disk");
        assert!(
            metadata(&peer, &manager, DEVICE, 999, 8192, None)
                .await
                .is_err()
        );
        assert!(
            metadata(&peer, &manager, DEVICE, 123, 4096, None)
                .await
                .is_err()
        );
        state.lock().unwrap().duplicate = true;
        assert!(matches!(inspect().await, Err(Changed)));
        state.lock().unwrap().duplicate = false;
        state.lock().unwrap().protected = true;
        assert!(matches!(inspect().await, Err(Protected)));
        state.lock().unwrap().protected = false;
        state.lock().unwrap().mounted = true;
        assert!(matches!(inspect().await, Err(Protected)));
        assert!(
            metadata(&peer, &manager, DEVICE, 123, 8192, Some(Path::new(TARGET)))
                .await
                .is_ok()
        );
        assert!(state.lock().unwrap().calls.is_empty());
        let fs = peer.proxy(NODE, FILESYSTEM).await.unwrap();
        for action in [
            MediaAction::MountReadOnly,
            MediaAction::MountReadWrite,
            MediaAction::Unmount,
        ] {
            let point = send(&fs, action).await.unwrap();
            assert_eq!(
                point.as_deref(),
                (action != MediaAction::Unmount).then_some(TARGET)
            );
        }
        assert_eq!(
            state.lock().unwrap().calls,
            [
                "ro,nosuid,nodev,noexec",
                "rw,nosuid,nodev,noexec",
                "unmount"
            ]
        );
        server.release_name(NAME).await.unwrap();
        assert!(peer.verify().await.is_err());
    })
    .await
    .unwrap();
}

#[test]
fn exact_paths_and_single_mount_are_required_even_for_removable_drives() {
    for bad in [
        b"" as &[u8],
        b"/dev/a",
        b"/dev/a\0other\0",
        b"/dev/a\n\0",
        b"/dev/a\xff\0",
    ] {
        assert!(cstring(bad).is_err());
    }
    let target = Path::new("/run/media/user/My Disk");
    let active = b"/run/media/user/My Disk\0".to_vec();
    assert!(mounted(&[active.clone(), b"/home\0".to_vec()], Some(target)).is_err());
    assert!(mounted(std::slice::from_ref(&active), None).is_err());
    assert!(mounted(&[active], Some(target)).is_ok());
    assert!(mounted(&[b"/boot\0".to_vec()], Some(Path::new("/boot"))).is_err());
    assert!(mounted(&[], Some(target)).is_err());
    assert!(mounted(&[], None).is_ok());
    assert!(!token("swap\u{200b}") && !token("") && !token("id/other"));
    assert!(token("0a12-FFBB"));
}

#[test]
fn a_success_reply_without_the_requested_mount_protections_is_unconfirmed() {
    use super::super::mounts::parse;
    use MediaAction::*;
    let check = |access: &str, superblock: &str, path: &str, action| {
        let table = format!("23 4 8:1 / /media/archive {access} - ext4 /dev/test {superblock}");
        let row = parse(&table).unwrap().pop();
        confirm(Some(path.to_owned()), row, action)
    };
    let target = "/media/archive";
    let ro = "ro,nodev,nosuid,noexec";
    let rw = "rw,nodev,nosuid,noexec";
    assert_eq!(check(ro, "rw", target, MountReadOnly), Ok(()));
    assert_eq!(check(rw, "rw", target, MountReadWrite), Ok(()));
    assert_eq!(check(rw, "ro", target, MountReadWrite), Err(Unconfirmed));
    assert_eq!(
        check(ro, "rw", "/media/new", MountReadOnly),
        Err(Unconfirmed)
    );
    for partial in ["ro,noexec,nodev", "ro,nosuid,nodev", "ro,noexec,nosuid", rw] {
        assert_eq!(
            check(partial, "rw", target, MountReadOnly),
            Err(Unconfirmed)
        );
    }
    assert_eq!(confirm(None, None, Unmount), Ok(()));
    assert_eq!(confirm(None, None, MountReadOnly), Err(Unconfirmed));
}
