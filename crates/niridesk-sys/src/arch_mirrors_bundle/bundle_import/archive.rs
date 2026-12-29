//! Decode a single complete gzip member without extracting anything. The old
//! and new exporters require only short ASCII member names. Reject extended
//! headers before tar can give a later entry a second, unreviewed identity.
//! The manifest binds names, lengths, categories and bytes, not authorship.

use super::super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_ARCHIVE_BYTES, MAX_BUNDLE_ENTRIES,
    MAX_BUNDLE_SINGLE_FILE_BYTES, MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES, MAX_USER_ENV_VARS,
    PortableBundleManifest, PortableScope, is_portable_bundle_allowlisted, validate_env_value,
    validate_posix_env_key,
};
use super::tar_guard::{normalize_bundle_entry_path, validate_single_tar_path};
use crate::{db::sha256_hex, system_ops::SystemOpsError as Error};
use flate2::bufread::GzDecoder;
use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
};

const STREAM: u64 = MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES + 4 * 1024 * 1024;
const MANIFEST: usize = 128 * 1024;

fn invalid(message: &str) -> Error {
    Error::Validation(message.into())
}
fn denied() -> Error {
    Error::PermissionDenied("unsafe archive member".into())
}

pub(super) struct Decoded {
    pub version: u32,
    pub files: BTreeMap<String, Vec<u8>>,
}

fn inflate(blob: &[u8]) -> Result<Vec<u8>, Error> {
    if blob.len() as u64 > MAX_BUNDLE_ARCHIVE_BYTES {
        return Err(denied());
    }
    let mut stream = GzDecoder::new(blob);
    let mut raw = Vec::new();
    stream
        .by_ref()
        .take(STREAM + 1)
        .read_to_end(&mut raw)
        .map_err(|_| invalid("invalid gzip stream"))?;
    if raw.len() as u64 > STREAM || raw.len() % 512 != 0 || !stream.into_inner().is_empty() {
        return Err(invalid("incomplete, oversized or concatenated archive"));
    }
    Ok(raw)
}

fn extract(raw: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, Error> {
    let mut archive = tar::Archive::new(raw);
    let mut files = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut end = 0usize;
    let mut total = 0u64;
    // Raw mode disables GNU long-name resolution and PAX attribute merging.
    // Reject all extension records, sparse/special entries and unused link data.
    let entries = archive.entries().map_err(|_| denied())?.raw(true);
    for result in entries {
        let entry = result.map_err(|_| denied())?;
        let header = entry.header();
        let dir = header.entry_type().is_dir();
        if seen.len() >= MAX_BUNDLE_ENTRIES
            || entry.raw_header_position() != end as u64
            || !(dir || header.entry_type().is_file())
            || entry.link_name_bytes().is_some()
            || (dir && entry.size() != 0)
            || entry.size() > MAX_BUNDLE_SINGLE_FILE_BYTES
        {
            return Err(denied());
        }
        let name = entry.path_bytes();
        let bytes = header.as_bytes();
        if name.len() > 99
            || name.is_empty()
            || bytes[..name.len()] != *name
            || bytes[name.len()..100].iter().any(|b| *b != 0)
            || bytes[157..257].iter().any(|b| *b != 0)
        {
            return Err(denied());
        }
        let path = std::str::from_utf8(&name).map_err(|_| denied())?;
        let path = normalize_bundle_entry_path(path, dir).map_err(|_| denied())?;
        if !(path.is_empty() && dir) {
            validate_single_tar_path(&path, dir).map_err(|_| denied())?;
        }
        if !seen.insert(path.clone()) {
            return Err(invalid("duplicate member in portable bundle"));
        }
        total += entry.size();
        if total > MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES
            || (path == BUNDLE_MANIFEST_FILENAME && entry.size() > MANIFEST as u64)
        {
            return Err(invalid("oversized portable bundle"));
        }
        let at = entry.raw_file_position() as usize;
        let stop = at + entry.size() as usize;
        end = stop.next_multiple_of(512);
        if at != entry.raw_header_position() as usize + 512
            || end > raw.len()
            || raw[stop..end].iter().any(|b| *b != 0)
        {
            return Err(denied());
        }
        if !dir {
            files.insert(path, raw[at..stop].to_vec());
        }
    }
    // tar permits EOF in place of the two zero records and stops on a
    // single zero record. Do not hide an unverified second archive there.
    if raw.len() < end + 1024 || raw[end..].iter().any(|b| *b != 0) {
        return Err(invalid("incomplete tar or unexpected trailing data"));
    }
    Ok(files)
}

fn legacy(name: &str, bytes: &[u8]) -> Result<(), Error> {
    // These formats used to be accepted as writable payloads. Preserve
    // structural checks for v1, but never install environment or editor data.
    if name == "config/zed/settings.json" {
        let source = std::str::from_utf8(bytes).map_err(|_| invalid("invalid JSONC"))?;
        crate::system_ops::validate_jsonc_text(source).map_err(|_| invalid("invalid JSONC"))?;
    } else if name.ends_with(".json") {
        serde_json::from_slice::<serde_json::Value>(bytes).map_err(|_| invalid("invalid JSON"))?;
    } else if name == "config/environment.d/61-niridesk-user-env.conf" {
        let source = std::str::from_utf8(bytes).map_err(|_| denied())?;
        let mut keys = HashSet::new();
        for line in source
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let (key, value) = line.split_once('=').ok_or_else(denied)?;
            let key = validate_posix_env_key(key).map_err(|_| invalid("invalid variable name"))?;
            if !keys.insert(key) {
                return Err(invalid("duplicate key in environment"));
            }
            if keys.len() > MAX_USER_ENV_VARS {
                return Err(denied());
            }
            validate_env_value(value).map_err(|_| invalid("invalid environment value"))?;
        }
    }
    Ok(())
}

pub(super) fn decode(blob: &[u8]) -> Result<Decoded, Error> {
    let mut files = extract(&inflate(blob)?)?;
    let payload = files
        .remove(BUNDLE_MANIFEST_FILENAME)
        .ok_or_else(|| invalid("missing niridesk-bundle.json"))?;
    let manifest: PortableBundleManifest =
        serde_json::from_slice(&payload).map_err(|_| invalid("invalid portable manifest"))?;
    let version = manifest.format_version;
    if !matches!(version, 1 | BUNDLE_FORMAT_VERSION) {
        return Err(invalid("unsupported portable bundle version"));
    }
    if manifest.files.is_empty() && files.is_empty() {
        return Err(invalid("zero portable configuration files"));
    }
    let mut seen = HashSet::new();
    for meta in &manifest.files {
        if !seen.insert(&meta.archive_path) {
            return Err(invalid("duplicate manifest entry"));
        }
    }
    for meta in &manifest.files {
        let name = &meta.archive_path;
        let body = files
            .get(name)
            .ok_or_else(|| invalid("file missing from archive payload"))?;
        if body.len() as u64 != meta.byte_len {
            return Err(invalid("byte length mismatch"));
        }
        if sha256_hex(body) != meta.sha256 {
            return Err(invalid("SHA-256 checksum mismatch"));
        }
        let expected = if version == 1 {
            legacy(name, body)?;
            is_portable_bundle_allowlisted(name)
        } else {
            PortableScope::of(name, version).map(|p| p.category())
        };
        if expected != Some(meta.category) {
            return Err(invalid("unexpected bundle category or name"));
        }
    }
    if files.len() != seen.len() {
        return Err(invalid("file missing from manifest.files"));
    }
    Ok(Decoded { version, files })
}
