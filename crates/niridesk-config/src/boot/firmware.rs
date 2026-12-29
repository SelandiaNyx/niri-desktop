//! EFI Boot Loader Interface and the active UEFI load option. Consult
//! actual firmware attributes, the selected and discovered entry IDs and
//! the GPT media path. Directory names, partition labels and human menu
//! titles cannot identify a running loader. A conflicting selector blocks
//! changes even if a persistent default also exists.

use super::{
    Checked, Issue,
    entries::{component, id},
};
use Issue::{Firmware as Bad, Override, UnknownLoader, Unsupported};
use std::collections::BTreeSet;

pub(super) const LOADER: &str = "4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";
const GLOBAL: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const VOLATILE: u32 = 6;
const PERSISTENT: u32 = 7;

pub(super) struct Variable {
    pub(super) bytes: Vec<u8>,
    pub(super) stamp: String,
}
pub(super) trait Variables {
    /// Only a verified, mounted directory and ENOENT mean absence.
    fn read(&mut self, name: &str, guid: &str) -> Checked<Option<Variable>>;
}

fn payload(data: &[u8], attr: u32) -> Checked<&[u8]> {
    data.strip_prefix(&attr.to_le_bytes())
        .filter(|v| !v.is_empty())
        .ok_or(Bad)
}

fn required(store: &mut impl Variables, key: &str, guid: &str, attr: u32) -> Checked<Vec<u8>> {
    let data = store.read(key, guid)?.ok_or(Bad)?;
    Ok(payload(&data.bytes, attr)?.to_owned())
}

fn strings(raw: &[u8]) -> Checked<Vec<String>> {
    if raw.is_empty() || !raw.len().is_multiple_of(2) || raw.len() > 64 * 1024 {
        return Err(Bad);
    }
    let words: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|n| u16::from_le_bytes(*n))
        .collect();
    let mut result = Vec::new();
    for field in words.strip_suffix(&[0]).ok_or(Bad)?.split(|v| *v == 0) {
        if field.is_empty() || field.len() > 256 || result.len() >= 256 {
            return Err(Bad);
        }
        let decoded = String::from_utf16(field).map_err(|_| Bad)?;
        if !decoded.bytes().all(|v| v.is_ascii_graphic() || v == b' ') {
            return Err(Bad);
        }
        result.push(decoded);
    }
    Ok(result)
}

fn single(raw: &[u8]) -> Checked<String> {
    let mut values = strings(raw)?;
    if values.len() != 1 {
        return Err(Bad);
    }
    values.pop().ok_or(Bad)
}

pub(super) fn systemd_version(info: &str) -> bool {
    info.strip_prefix("systemd-boot ").is_some_and(|version| {
        version.len() <= 80
            && version.starts_with(|c: char| c.is_ascii_digit())
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
    })
}

fn guid(bytes: &[u8]) -> Checked<String> {
    // EFI_GUID stores the first three fields little endian.
    let mut data: [u8; 16] = bytes.try_into().map_err(|_| Bad)?;
    if data == [0; 16] {
        return Err(Bad);
    }
    data[0..4].reverse();
    data[4..6].reverse();
    data[6..8].reverse();
    let mut result = String::new();
    for (i, b) in data.into_iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            result.push('-');
        }
        result.push_str(&format!("{b:02x}"));
    }
    Ok(result)
}

fn word(bytes: &[u8]) -> Checked<u16> {
    Ok(u16::from_le_bytes(bytes.try_into().map_err(|_| Bad)?))
}

/// UEFI 2.10 §3.1.3 and table 10.54: only an active, single GPT hard
/// drive node followed by one explicit x86_64 loader file. Never use an
/// arbitrary filename from a firmware option to open a file as root.
fn direct_loader(data: &[u8], uuid: &str) -> Checked<&'static str> {
    let option = data.strip_prefix(&1u32.to_le_bytes()).ok_or(Bad)?;
    let size = word(option.get(..2).ok_or(Bad)?)? as usize;
    let description = &option[2..];
    let end = description
        .as_chunks::<2>()
        .0
        .iter()
        .position(|pair| *pair == [0, 0])
        .ok_or(Bad)?;
    let nodes = description
        .get((end + 1) * 2..)
        .filter(|s| s.len() == size)
        .ok_or(Bad)?;
    let drive = nodes.get(..42).ok_or(Bad)?;
    if drive[..4] != [4, 1, 42, 0]
        || drive[40..] != [2, 2]
        || drive[4..8] == [0; 4]
        || drive[8..16] == [0; 8]
        || drive[16..24] == [0; 8]
        || guid(&drive[24..40])? != uuid
    {
        return Err(Bad);
    }
    let file = nodes[42..].strip_suffix(&[0x7f, 0xff, 4, 0]).ok_or(Bad)?;
    if !file.starts_with(&[4, 4]) || word(file.get(2..4).ok_or(Bad)?)? as usize != file.len() {
        return Err(Bad);
    }
    match single(&file[4..])?.to_ascii_lowercase().as_str() {
        "\\efi\\systemd\\systemd-bootx64.efi" => Ok("EFI/systemd/systemd-bootx64.efi"),
        "\\efi\\boot\\bootx64.efi" => Ok("EFI/BOOT/BOOTX64.EFI"),
        _ => Err(UnknownLoader),
    }
}

pub(super) struct Firmware {
    pub(super) uuid: String,
    pub(super) info: String,
    pub(super) loader: &'static str,
    pub(super) names: Vec<String>,
    pub(super) selected: String,
    pub(super) saved: Option<String>,
    pub(super) stamp: Option<String>,
}

pub(super) fn read(store: &mut impl Variables) -> Checked<Firmware> {
    let info = store.read("LoaderInfo", LOADER)?.ok_or(UnknownLoader)?;
    let info = single(payload(&info.bytes, VOLATILE)?)?;
    if !systemd_version(&info) {
        return Err(UnknownLoader);
    }
    let flags = required(store, "LoaderFeatures", LOADER, VOLATILE)?;
    // BOOT_LOADER_FEATURE_ENTRY_DEFAULT, independent from one-shot support.
    let flags = u64::from_le_bytes(flags.as_slice().try_into().map_err(|_| Bad)?);
    if flags & (1 << 2) == 0 {
        return Err(Unsupported);
    }
    for name in [
        "LoaderEntryOneShot",
        "LoaderEntryPreferred",
        "LoaderEntrySysFail",
    ] {
        if store.read(name, LOADER)?.is_some() {
            return Err(Override);
        }
    }
    if store.read("BootNext", GLOBAL)?.is_some() {
        return Err(Override);
    }
    let current = word(&required(store, "BootCurrent", GLOBAL, VOLATILE)?)?;
    let order = required(store, "BootOrder", GLOBAL, PERSISTENT)?;
    if !order.len().is_multiple_of(2) || !order.starts_with(&current.to_le_bytes()) {
        return Err(Override);
    }
    let uuid =
        single(&required(store, "LoaderDevicePartUUID", LOADER, VOLATILE)?)?.to_ascii_lowercase();
    let boot = required(store, &format!("Boot{current:04X}"), GLOBAL, PERSISTENT)?;
    let loader = direct_loader(&boot, &uuid)?;
    // Boot#### records a configured path, not necessarily the executable
    // that ran. Match the image path exported by the loader itself. A
    // chainloader may omit FilePath or point at a different first stage.
    let loaded = single(&required(store, "LoaderImageIdentifier", LOADER, VOLATILE)?)?;
    if !loaded
        .replace('\\', "/")
        .eq_ignore_ascii_case(&format!("/{loader}"))
        || store.read("LoaderDeviceURL", LOADER)?.is_some()
    {
        return Err(UnknownLoader);
    }
    let names = strings(&required(store, "LoaderEntries", LOADER, VOLATILE)?)?;
    let mut unique = BTreeSet::new();
    for name in &names {
        if !(id(name) || (name.starts_with("auto-") && component(name))) || !unique.insert(name) {
            return Err(Issue::Entries);
        }
    }
    let selected = single(&required(store, "LoaderEntrySelected", LOADER, VOLATILE)?)?;
    if !id(&selected) || !unique.contains(&selected) {
        return Err(Issue::Entries);
    }
    let (saved, stamp) = match store.read("LoaderEntryDefault", LOADER)? {
        None => (None, None),
        Some(data) => {
            let value = single(payload(&data.bytes, PERSISTENT)?)?;
            if !id(&value) || !unique.contains(&value) {
                return Err(Issue::Default);
            }
            (Some(value), Some(data.stamp))
        }
    };
    Ok(Firmware {
        uuid,
        info,
        loader,
        names,
        selected,
        saved,
        stamp,
    })
}

#[cfg(test)]
#[path = "firmware_tests.rs"]
mod tests;
