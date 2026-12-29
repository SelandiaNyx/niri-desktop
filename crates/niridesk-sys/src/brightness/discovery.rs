//! Passive Linux discovery. Inspect only the kernel's class links and the
//! matching DRM connector's DDC adapter. No bus probing, I²C opens, external
//! processes, writes, or fallback from a failed connector to another device.
//! All functions in this module belong on a blocking worker.

use super::{ddcci, types::*};
use crate::fs_safe::{read_bytes_bounded_strict, read_string_bounded_strict};
use BrightnessError::*;
use ring::digest::{Context, SHA256};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 512;

#[derive(Clone)]
pub(super) struct Tree {
    pub sys: PathBuf,
    pub dev: PathBuf,
    #[cfg(test)]
    pub simulated: bool,
}

impl Tree {
    pub fn system() -> Self {
        Self {
            sys: "/sys".into(),
            dev: "/dev".into(),
            #[cfg(test)]
            simulated: false,
        }
    }

    fn verify_sysfs(&self, path: &Path) -> Result<()> {
        #[cfg(test)]
        if self.simulated {
            return Ok(());
        }
        let fs = rustix::fs::statfs(path).map_err(|_| Unverified)?;
        if fs.f_type != libc::SYSFS_MAGIC {
            return Err(Unverified);
        }
        Ok(())
    }

    fn directory(&self, link: &Path) -> Result<PathBuf> {
        let dir = fs::canonicalize(link).map_err(|_| Unverified)?;
        if !dir.starts_with(self.sys.join("devices")) || !dir.is_dir() {
            return Err(Unverified);
        }
        self.verify_sysfs(&dir)?;
        Ok(dir)
    }

    fn node(&self, bus: u8) -> Result<fs::Metadata> {
        let node = self.dev.join(format!("i2c-{bus}"));
        let meta = node.symlink_metadata().map_err(|_| Unverified)?;
        #[cfg(test)]
        if self.simulated && meta.is_file() {
            return Ok(meta);
        }
        // The kernel i2c-dev ABI assigns major 89 and the adapter's bus
        // number as minor. Never trust a similarly named file or proxy.
        if !meta.file_type().is_char_device()
            || rustix::fs::major(meta.rdev()) != 89
            || rustix::fs::minor(meta.rdev()) != u32::from(bus)
        {
            return Err(Unverified);
        }
        use rustix::fs::{Access, access};
        access(&node, Access::READ_OK | Access::WRITE_OK).map_err(|_| Permission)?;
        Ok(meta)
    }

    fn have_tool(&self) -> bool {
        #[cfg(test)]
        if self.simulated {
            return true;
        }
        ddcci::available()
    }
}

struct Fingerprint(Context);
impl Fingerprint {
    fn new(domain: &[u8]) -> Self {
        let mut ctx = Context::new(&SHA256);
        ctx.update(domain);
        Self(ctx)
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.update(&(b.len() as u64).to_le_bytes());
        self.0.update(b);
    }
    fn file(&mut self, path: &Path, meta: &fs::Metadata) {
        self.bytes(path.as_os_str().as_encoded_bytes());
        self.0.update(&meta.dev().to_le_bytes());
        self.0.update(&meta.ino().to_le_bytes());
    }
    fn finish(self) -> Result<BrightnessKey> {
        self.0.finish().as_ref().try_into().map_err(|_| Unverified)
    }
}

// Kernel resources in these classes have short identifiers. Do not
// destructively sanitize a name and then send it to logind as another one.
fn component(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 255
        && !text.starts_with(['.', '-'])
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:.".contains(&c))
}

fn class_names(tree: &Tree, class: &str) -> Result<Vec<String>> {
    let path = tree.sys.join("class").join(class);
    let dir = match fs::read_dir(&path) {
        Ok(v) => v,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(Unverified),
    };
    tree.verify_sysfs(&path)?;
    let mut names = Vec::new();
    for entry in dir.take(MAX_ENTRIES + 1) {
        if names.len() >= MAX_ENTRIES {
            return Err(Unverified);
        }
        let name = entry
            .map_err(|_| Unverified)?
            .file_name()
            .into_string()
            .map_err(|_| Unverified)?;
        names.push(name);
    }
    names.sort_unstable();
    Ok(names)
}

fn text(path: &Path) -> Result<String> {
    // sysfs attributes advertise PAGE_SIZE even for single-byte values.
    read_string_bounded_strict(path, 65536, true).map_err(|_| Unreadable)
}

pub(super) fn number(path: &Path) -> Result<u64> {
    let s = text(path)?;
    let raw = s.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Unreadable);
    }
    raw.parse().map_err(|_| Unreadable)
}

fn panel(tree: &Tree, name: &str) -> Result<BrightnessDevice> {
    if !component(name) {
        return Err(Unverified);
    }
    let link = tree.sys.join("class/backlight").join(name);
    let dir = tree.directory(&link)?;
    let mut key = Fingerprint::new(b"nd-panel-v1");
    key.file(&link, &link.symlink_metadata().map_err(|_| Unverified)?);
    key.file(&dir, &dir.symlink_metadata().map_err(|_| Unverified)?);
    let path = dir.join("brightness");
    let meta = path.symlink_metadata().map_err(|_| Unverified)?;
    if !meta.is_file() {
        return Err(Unverified);
    }
    key.file(&path, &meta);
    let max_raw = number(&dir.join("max_brightness"))?;
    if max_raw == 0 {
        return Err(Unreadable);
    }
    key.bytes(&max_raw.to_le_bytes());
    Ok(BrightnessDevice {
        backend: BrightnessBackend::SysfsBacklight {
            device_name: name.into(),
            sysfs_dir: dir,
            max_raw,
        },
        link: Link::Panel {
            attr: (meta.dev(), meta.ino()),
        },
        key: key.finish()?,
    })
}

fn connector(name: &str) -> Option<&str> {
    let (card, output) = name.split_once('-')?;
    let index = card.strip_prefix("card")?;
    if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) || !component(output) {
        return None;
    }
    // Embedded display links use the kernel backlight class, not MCCS.
    if ["eDP-", "LVDS-", "DSI-"]
        .iter()
        .any(|prefix| output.starts_with(prefix))
    {
        return None;
    }
    Some(card)
}

fn connected(tree: &Tree, card: &str, name: &str) -> Result<Option<PathBuf>> {
    let class = tree.sys.join("class/drm");
    let runtime = class.join(card).join("device/power/runtime_status");
    match read_string_bounded_strict(&runtime, 65536, true) {
        Ok(s) if !matches!(s.trim(), "active" | "unsupported") => return Err(Sleeping),
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(Unverified),
        _ => {}
    }
    let dir = tree.directory(&class.join(name))?;
    match text(&dir.join("status"))?.trim() {
        "connected" => Ok(Some(dir)),
        "disconnected" => Ok(None),
        _ => Err(Unverified),
    }
}

fn adapter(tree: &Tree, dir: &Path) -> Result<(u8, PathBuf)> {
    // drm_connector_attach_ddc() links this connector to the adapter.
    // Require the same kernel object to be registered on the I²C bus.
    let path = tree.directory(&dir.join("ddc"))?;
    let id = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Unverified)?;
    let bus = id
        .strip_prefix("i2c-")
        .and_then(|s| s.parse::<u8>().ok())
        .ok_or(Unverified)?;
    if id != format!("i2c-{bus}")
        || tree.directory(&tree.sys.join("bus/i2c/devices").join(id))? != path
    {
        return Err(Unverified);
    }
    Ok((bus, path))
}

pub(super) fn valid_edid(data: &[u8]) -> bool {
    data.len() >= 128
        && data.starts_with(&[0, 255, 255, 255, 255, 255, 255, 0])
        && data.len() == (usize::from(data[126]) + 1) * 128
        && data
            .as_chunks::<128>()
            .0
            .iter()
            .all(|block| block.iter().fold(0u8, |s, v| s.wrapping_add(*v)) == 0)
}

fn external(
    tree: &Tree,
    name: &str,
    dir: &Path,
    bus: u8,
    adapter: &Path,
) -> Result<BrightnessDevice> {
    if text(&dir.join("enabled"))?.trim() != "enabled" {
        return Err(Sleeping);
    }
    let edid = read_bytes_bounded_strict(&dir.join("edid"), 65536, true).map_err(|_| Unverified)?;
    if !valid_edid(&edid) {
        return Err(Unverified);
    }
    let meta = tree.node(bus)?;
    if !tree.have_tool() {
        return Err(MissingTool);
    }
    let link = dir.join("ddc");
    let mut key = Fingerprint::new(b"nd-ddc-v1");
    key.file(dir, &dir.symlink_metadata().map_err(|_| Unverified)?);
    key.file(&link, &link.symlink_metadata().map_err(|_| Unverified)?);
    key.file(
        adapter,
        &adapter.symlink_metadata().map_err(|_| Unverified)?,
    );
    key.file(&tree.dev.join(format!("i2c-{bus}")), &meta);
    // Keep raw EDID (including any serial number) out of UI, IPC and logs.
    key.bytes(&edid);
    Ok(BrightnessDevice {
        backend: BrightnessBackend::DdcCi {
            output_name: name.into(),
            i2c_bus: Some(bus.into()),
        },
        key: key.finish()?,
        link: Link::External { bus },
    })
}

impl BrightnessInventory {
    fn problem(&mut self, name: String, reason: BrightnessError, external: bool) {
        self.problems.push(BrightnessProblem {
            name,
            reason,
            external,
        });
    }

    pub(super) fn scan(tree: &Tree) -> Self {
        let mut list = Self::default();
        match class_names(tree, "backlight") {
            Ok(names) => {
                for name in names {
                    match panel(tree, &name) {
                        Ok(item) => list.devices.push(item),
                        Err(e) => list.problem(
                            if component(&name) {
                                name
                            } else {
                                String::new()
                            },
                            e,
                            false,
                        ),
                    }
                }
            }
            Err(e) => list.problem(String::new(), e, false),
        }
        let names = match class_names(tree, "drm") {
            Ok(names) => names,
            Err(e) => {
                list.problem(String::new(), e, true);
                return list;
            }
        };
        // Detect an ambiguous bus before testing EDID or permissions.
        // A hub must not redirect writes when a sibling has a bad EDID.
        let mut adapters = BTreeMap::<u8, Vec<_>>::new();
        for name in names {
            let Some(card) = connector(&name) else {
                continue;
            };
            let dir = match connected(tree, card, &name) {
                Ok(Some(dir)) => dir,
                Ok(None) => continue,
                Err(e) => {
                    list.problem(name, e, true);
                    continue;
                }
            };
            match adapter(tree, &dir) {
                Ok((bus, path)) => adapters.entry(bus).or_default().push((name, dir, path)),
                Err(e) => list.problem(name, e, true),
            }
        }
        for (bus, targets) in adapters {
            let shared = targets.len() != 1;
            for (name, dir, path) in targets {
                if shared {
                    list.problem(name, Ambiguous, true);
                    continue;
                }
                match external(tree, &name, &dir, bus, &path) {
                    Ok(item) => list.devices.push(item),
                    Err(e) => list.problem(name, e, true),
                }
            }
        }
        list
    }
}
