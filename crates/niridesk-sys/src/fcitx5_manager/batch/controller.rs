//! The Fcitx Controller1 contract. Route only to a verified, unique owner.
//! Missing session bus, ownership churn or a stale document aborts the request.
//! ReloadAddonConfig does not activate an unloaded add-on. Check CurrentUI too.

use super::*;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use zbus::{
    Address,
    address::{Transport, transport::UnixSocket},
    fdo::DBusProxy,
    names::BusName,
};

const NAME: &str = "org.fcitx.Fcitx5";
const OBJECT: &str = "/controller";
const INTERFACE: &str = "org.fcitx.Fcitx.Controller1";

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    unique: String,
    pid: u32,
    uid: u32,
}

trait Controller {
    async fn owner(&self) -> Option<Owner>;
    async fn classic(&self, owner: &Owner) -> Option<bool>;
    async fn reload(&self, owner: &Owner, slot: Slot) -> Option<()>;
}

fn local(address: &Address, uid: u32) -> bool {
    let Transport::Unix(unix) = address.transport() else {
        return false;
    };
    let UnixSocket::File(path) = unix.path() else {
        return false;
    };
    path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        && fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.file_type().is_socket() && meta.uid() == uid)
}

async fn connect() -> Option<zbus::Connection> {
    let address = tokio::task::spawn_blocking(|| {
        let address = Address::session().ok()?;
        local(&address, fs_safe::effective_uid()).then_some(address)
    })
    .await
    .ok()??;
    zbus::connection::Builder::address(address)
        .build()
        .await
        .ok()
}

impl Controller for zbus::Connection {
    async fn owner(&self) -> Option<Owner> {
        let bus = DBusProxy::new(self).await.ok()?;
        let name = BusName::try_from(NAME).ok()?;
        let owner = bus.get_name_owner(name).await.ok()?;
        let unique = BusName::try_from(owner.as_str()).ok()?;
        Some(Owner {
            unique: owner.to_string(),
            uid: bus.get_connection_unix_user(unique.clone()).await.ok()?,
            pid: bus.get_connection_unix_process_id(unique).await.ok()?,
        })
    }

    async fn classic(&self, owner: &Owner) -> Option<bool> {
        let response = self
            .call_method(
                Some(owner.unique.as_str()),
                OBJECT,
                Some(INTERFACE),
                "CurrentUI",
                &(),
            )
            .await
            .ok()?;
        Some(response.body().deserialize::<&str>().ok()? == "classicui")
    }

    async fn reload(&self, owner: &Owner, slot: Slot) -> Option<()> {
        let addon = match slot {
            Slot::Core => None,
            Slot::ClassicUi => Some("classicui"),
            Slot::Pinyin => Some("pinyin"),
            Slot::CloudPinyin => Some("cloudpinyin"),
            _ => return None,
        };
        let dest = Some(owner.unique.as_str());
        let iface = Some(INTERFACE);
        let response = if let Some(addon) = addon {
            self.call_method(dest, OBJECT, iface, "ReloadAddonConfig", &(addon,))
                .await
        } else {
            self.call_method(dest, OBJECT, iface, "ReloadConfig", &())
                .await
        }
        .ok()?;
        response.body().deserialize::<()>().ok()
    }
}

/// The guard includes unmodified provider settings when a cloud-related
/// action is involved. Recheck both before and after each bus round trip.
async fn deliver<C: Controller, F: Future<Output = bool>>(
    controller: &C,
    pid: u32,
    uid: u32,
    targets: &[Slot],
    unchanged: impl Fn() -> F,
) -> Option<()> {
    let owner = controller.owner().await?;
    if owner.pid != pid || owner.uid != uid || !owner.unique.starts_with(':') {
        return None;
    }
    for &slot in targets {
        if !matches!(
            slot,
            Slot::Core | Slot::ClassicUi | Slot::Pinyin | Slot::CloudPinyin
        ) {
            return None;
        }
        if slot == Slot::ClassicUi && (!unchanged().await || !controller.classic(&owner).await?) {
            return None;
        }
        if !unchanged().await || controller.owner().await? != owner {
            return None;
        }
        controller.reload(&owner, slot).await?;
        if controller.owner().await? != owner || !unchanged().await {
            return None;
        }
    }
    Some(())
}

#[derive(Clone)]
pub(super) struct Watch {
    root: PathBuf,
    files: Arc<[(Slot, Image)]>,
}

impl Watch {
    pub(super) fn capture(root: &Path, slots: impl IntoIterator<Item = Slot>) -> Result<Self> {
        let mut files = Vec::new();
        for slot in slots {
            let image = Image::read(root, slot)?;
            if let Some(text) = image.text()? {
                validation::existing(slot, text)?;
            }
            files.push((slot, image));
        }
        Ok(Self {
            root: root.into(),
            files: files.into(),
        })
    }

    pub(super) fn committed(review: &Fcitx5Review) -> Result<Self> {
        let watch = Self::capture(review.snapshot.root(), review.checked.iter().copied())?;
        for (slot, image) in watch.files.iter() {
            if review.proposals.contains_key(slot) {
                if review.after(*slot) != watch.text(*slot) {
                    return Err(Problem::Changed);
                }
            } else if image.file != review.snapshot.image(*slot)?.file {
                return Err(Problem::Changed);
            }
        }
        Ok(watch)
    }

    pub(super) fn text(&self, slot: Slot) -> Option<&str> {
        self.files
            .iter()
            .find(|(s, _)| *s == slot)?
            .1
            .text()
            .ok()
            .flatten()
    }

    fn current(&self) -> bool {
        self.files.iter().all(|(slot, expected)| {
            Image::read(&self.root, *slot).is_ok_and(|img| &img == expected)
        })
    }

    pub(super) async fn request(&self, pid: u32, targets: &[Slot]) -> bool {
        let watch = self.clone();
        let request = async {
            let conn = connect().await?;
            deliver(&conn, pid, fs_safe::effective_uid(), targets, || {
                let watch = watch.clone();
                async move {
                    tokio::task::spawn_blocking(move || {
                        watch.current() && runtime::current_process(pid)
                    })
                    .await
                    .unwrap_or(false)
                }
            })
            .await
        };
        matches!(
            tokio::time::timeout(super::super::FCITX5_REMOTE_TIMEOUT, request).await,
            Ok(Some(()))
        )
    }
}

#[cfg(test)]
mod tests;
