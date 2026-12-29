//! Cross-check the firmware GPT identifier against the actual device
//! mounted at a conventional ESP root. Never choose the first directory
//! found. Multiple boot volumes, bind submounts, count-renamed entries
//! and a menu that drifted since the firmware ran are read-only.

use super::{
    Checked, Image, Issue,
    assets::{Asset, Kind},
    entries,
    firmware::Firmware,
    platform::{Facts, file, stamp, trusted},
};
use Issue::{Entries as Bad, Volume};
use rustix::fs::{major, minor, statfs};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
};

const FAT_MAGIC: i64 = 0x4d44;

fn block(uuid: &str) -> Checked<u64> {
    // The UUID has already matched the parsed GPT signature, never raw
    // loader text. Follow only udev's direct ../../device alias.
    let dir = Path::new("/dev/disk/by-partuuid");
    trusted(dir)?;
    let target = fs::read_link(dir.join(uuid)).map_err(|_| Volume)?;
    let name = target
        .to_str()
        .and_then(|v| v.strip_prefix("../../"))
        .filter(|s| entries::component(s))
        .ok_or(Volume)?;
    let info = Path::new("/dev")
        .join(name)
        .symlink_metadata()
        .map_err(|_| Volume)?;
    if !info.file_type().is_block_device() || info.uid() != 0 {
        return Err(Volume);
    }
    Ok(info.rdev())
}

fn mounted<'a>(mounts: &'a str, device: &str) -> Checked<(&'a str, &'a str)> {
    let mut selected = None;
    for row in mounts.lines() {
        let (head, tail) = row.split_once(" - ").ok_or(Volume)?;
        let mut columns = head.split_ascii_whitespace();
        let disk = columns.nth(2).ok_or(Volume)?;
        let root = columns.next().ok_or(Volume)?;
        let path = columns.next().ok_or(Volume)?;
        if matches!(path, "/boot" | "/efi" | "/boot/efi") {
            if selected.is_some() || disk != device || root != "/" || !tail.starts_with("vfat ") {
                return Err(Volume);
            }
            selected = Some((path, row));
        } else if disk == device || path.starts_with("/boot/") || path.starts_with("/efi/") {
            return Err(Volume);
        }
    }
    selected.ok_or(Volume)
}

fn contents(path: &Path, device: u64, facts: &mut Facts) -> Checked<Option<String>> {
    let Some(data) = file(path, device, 64 * 1024)? else {
        return Ok(None);
    };
    facts.record(path, &data.stamp, &data.bytes);
    String::from_utf8(data.bytes).map(Some).map_err(|_| Bad)
}

fn directory(path: &Path, device: u64, facts: &mut Facts) -> Checked<()> {
    let meta = trusted(path)?;
    if meta.dev() != device {
        return Err(Volume);
    }
    facts.record(path, &stamp(&meta), &[]);
    Ok(())
}

fn no_unlisted_uki(root: &Path, device: u64, facts: &mut Facts) -> Checked<()> {
    let dir = root.join("EFI/Linux");
    if matches!(dir.symlink_metadata(),Err(e) if e.kind()==ErrorKind::NotFound) {
        return Ok(());
    }
    directory(&dir, device, facts)?;
    for (i, item) in fs::read_dir(dir).map_err(|_| Bad)?.enumerate() {
        let name = item
            .map_err(|_| Bad)?
            .file_name()
            .into_string()
            .map_err(|_| Bad)?;
        if i >= 128 || name.to_ascii_lowercase().ends_with(".efi") {
            return Err(Bad);
        }
    }
    Ok(())
}

fn matched_names(
    items: impl IntoIterator<Item = String>,
    names: &[String],
) -> Checked<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for (index, name) in items.into_iter().enumerate() {
        if index >= 256 {
            return Err(Bad);
        }
        if !name.to_ascii_lowercase().ends_with(".conf") {
            continue;
        }
        if !entries::id(&name) || !found.insert(name) || found.len() > 32 {
            return Err(Bad);
        }
    }
    let reported = names
        .iter()
        .filter(|n| entries::id(n))
        .cloned()
        .collect::<BTreeSet<_>>();
    if found.is_empty() || found != reported {
        return Err(Bad);
    }
    Ok(found)
}

fn names_on_disk(entries: &Path, names: &[String]) -> Checked<BTreeSet<String>> {
    let disk = fs::read_dir(entries)
        .map_err(|_| Bad)?
        .take(257)
        .map(|v| {
            v.map_err(|_| Bad)?
                .file_name()
                .into_string()
                .map_err(|_| Bad)
        })
        .collect::<Checked<Vec<_>>>()?;
    matched_names(disk, names)
}

pub(super) fn inventory(firmware: Firmware, mut facts: Facts, utility: Asset) -> Checked<Image> {
    let device = block(&firmware.uuid)?;
    let dev = format!("{}:{}", major(device), minor(device));
    let mounts = niridesk_fs::read_string_bounded_strict(
        Path::new("/proc/self/mountinfo"),
        4 * 1024 * 1024,
        true,
    )
    .map_err(|_| Volume)?;
    let (mount, row) = mounted(&mounts, &dev)?;
    facts.extend(row.as_bytes());
    let root = Path::new(mount);
    directory(root, device, &mut facts)?;
    if statfs(root).map_err(|_| Volume)?.f_type != FAT_MAGIC {
        return Err(Volume);
    }
    let loader = root.join(firmware.loader);
    let binary = Asset::inspect(&loader, Kind::Loader, device, &mut facts)?;
    // Match systemd-boot's embedded .sdmagic to LoaderInfo. A generic
    // fallback EFI executable could now belong to a different bootloader.
    let loader_data = file(&loader, device, 8 * 1024 * 1024)?.ok_or(Bad)?;
    let marker = format!("#### LoaderInfo: {} ####", firmware.info);
    if !loader_data
        .bytes
        .windows(marker.len())
        .any(|p| p == marker.as_bytes())
    {
        return Err(Issue::UnknownLoader);
    }
    facts.record(&loader, &loader_data.stamp, &loader_data.bytes);
    no_unlisted_uki(root, device, &mut facts)?;

    let dir = root.join("loader");
    let entries_dir = dir.join("entries");
    directory(&dir, device, &mut facts)?;
    directory(&entries_dir, device, &mut facts)?;
    let conf = contents(&dir.join("loader.conf"), device, &mut facts)?;
    let fallback = entries::fallback(conf.as_deref(), &firmware.names)?;
    if firmware.saved.is_none() && fallback.is_none() {
        return Err(Issue::Default);
    }
    let names = names_on_disk(&entries_dir, &firmware.names)?;
    let mut entries = Vec::with_capacity(names.len());
    let mut paths = BTreeMap::new();
    for name in names {
        let raw = contents(&entries_dir.join(&name), device, &mut facts)?.ok_or(Bad)?;
        let entry = entries::parse_entry(&name, &raw)?;
        for (asset, kind) in std::iter::once((&entry.linux, Kind::Kernel))
            .chain(entry.initrds.iter().map(|p| (p, Kind::Initrd)))
        {
            if let Some(prior) = paths.insert(asset.clone(), kind)
                && prior != kind
            {
                return Err(Bad);
            }
        }
        entries.push(entry);
    }
    let mut assets = vec![utility, binary];
    if paths.len() > 64 {
        return Err(Bad);
    }
    for (path, kind) in paths {
        let full = root.join(path.strip_prefix('/').ok_or(Bad)?);
        assets.push(Asset::inspect(&full, kind, device, &mut facts)?);
    }
    // Do not infer which entry booted from its module flavor. Distinct
    // entries may have identical names, images and kernel releases.
    entries.sort_by_key(|entry| firmware.names.iter().position(|id| id == &entry.id));
    Ok(Image {
        root: mount.to_owned(),
        entries,
        selected: firmware.selected,
        fallback,
        default: firmware.saved,
        stamp: firmware.stamp,
        facts: facts.finish(),
        assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_guessing_from_mount_order_bind_mount_or_device_alias() {
        let raw = "1 0 8:1 / / rw - ext4 /dev/a rw\n2 1 8:2 / /boot rw - vfat /dev/b rw";
        assert_eq!(mounted(raw, "8:2").unwrap().0, "/boot");
        assert_eq!(
            mounted(&raw.replace("/boot", "/efi"), "8:2").unwrap().0,
            "/efi"
        );
        for invalid in [
            raw.replace(" / /boot", " /folder /boot"),
            raw.replace("vfat", "btrfs"),
            raw.replace("8:2", "8:3"),
            format!("{raw}\n3 1 8:3 / /boot/loader rw - ext4 /dev/c rw"),
            format!("{raw}\n3 1 8:2 / /other rw - vfat /dev/b rw"),
            format!("{raw}\n3 1 8:3 / /efi rw - vfat /dev/c rw"),
        ] {
            assert_eq!(mounted(&invalid, "8:2"), Err(Volume));
        }
    }
    #[test]
    fn menu_must_agree_with_the_firmware_and_have_no_counted_entries() {
        let menu = vec!["arch.conf".to_owned(), "auto-windows".into()];
        assert!(matched_names(["arch.conf".into()], &menu).is_ok());
        for invalid in [
            vec![],
            vec!["arch+2.conf"],
            vec!["arch.conf", "ARCH.CONF"],
            vec!["arch.conf", "unseen.conf"],
        ] {
            assert_eq!(
                matched_names(invalid.into_iter().map(str::to_string), &menu),
                Err(Bad)
            );
        }
    }
}
