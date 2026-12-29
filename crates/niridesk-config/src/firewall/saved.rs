//! Public firewalld policy used for an unprivileged preview, with or without
//! a running daemon. Even --get-default-zone on firewall-offline-cmd requires
//! root. Read only fixed, public, single-link files here. A privileged write
//! independently checks the manager's interpretation and both rule sets.

use super::{Issue, Result, request::valid_name};
use crate::proof;
use niridesk_fs::transaction::Directory;
use std::{io::ErrorKind, path::Path};

#[cfg(test)]
mod tests;
mod xml;

#[derive(Clone, PartialEq, Eq)]
pub struct SavedPolicy {
    pub(super) name: String,
    pub(super) keys: Vec<String>,
    // Changes to metadata, comments, the default or override precedence
    // invalidate a plan, even when all displayed port numbers still match.
    pub(super) revision: String,
    pub(super) context: String,
    pub(super) editable: bool,
}

const CONFIG_LIMIT: usize = 64 * 1024;
const ZONE_LIMIT: usize = 256 * 1024;

fn plain(dir: &Directory, name: &str, gid: u32, limit: usize) -> Result<Option<(String, String)>> {
    let before = match dir.public_stamp(Path::new(name), gid, limit) {
        Ok(stamp) => stamp,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Issue::Protected),
    };
    let file = dir
        .read(name.as_ref(), limit)
        .map_err(|_| Issue::Unreadable)?
        .ok_or(Issue::Stale)?;
    if file.stamp != before {
        return Err(Issue::Stale);
    }
    dir.verify().map_err(|_| Issue::Stale)?;
    let text = String::from_utf8(file.data).map_err(|_| Issue::Unreadable)?;
    let version = proof::content(&format!("firewalld-{name}-{before:?}"), Some(&text));
    Ok(Some((text, version)))
}

fn default_zone(config: &str) -> Result<&str> {
    let mut selected = None;
    for line in config.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or(Issue::Protected)?;
        if key.trim().eq_ignore_ascii_case("DefaultZone") {
            let name = value.trim();
            if key.trim() != "DefaultZone" || !valid_name(name) || selected.replace(name).is_some()
            {
                return Err(Issue::Protected);
            }
        }
        // An apparent stop which leaves all chains installed is not a
        // reversible protection switch. Never claim it disabled the firewall.
        if key.trim().eq_ignore_ascii_case("CleanupOnExit")
            && !value.trim().eq_ignore_ascii_case("yes")
        {
            return Err(Issue::Protected);
        }
    }
    selected.ok_or(Issue::Protected)
}

impl SavedPolicy {
    /// Validate an in-memory zone document without joining a caller's
    /// path. Production observers always supply their own fixed roots.
    pub fn parse(name: &str, text: &str) -> Result<Self> {
        if !valid_name(name) || text.len() > ZONE_LIMIT {
            return Err(Issue::Invalid);
        }
        let doc = xml::parse(text)?;
        Ok(Self {
            name: name.into(),
            keys: doc.keys,
            context: doc.context,
            revision: proof::content(name, Some(text)),
            editable: doc.editable,
        })
    }

    pub fn system(active: Option<&str>) -> Result<Self> {
        Self::load(
            Path::new("/etc/firewalld"),
            Path::new("/usr/lib/firewalld/zones"),
            active,
            0,
            0,
        )
    }

    fn load(
        config: &Path,
        vendor: &Path,
        active: Option<&str>,
        uid: u32,
        gid: u32,
    ) -> Result<Self> {
        let etc = Directory::open(config, uid).map_err(|_| Issue::Unreadable)?;
        let (configuration, base) =
            plain(&etc, "firewalld.conf", gid, CONFIG_LIMIT)?.ok_or(Issue::Unreadable)?;
        let default = default_zone(&configuration)?;
        let name = active.unwrap_or(default);
        if !valid_name(name) {
            return Err(Issue::Invalid);
        }
        let zones = etc
            .child("zones".as_ref(), false, false)
            .map_err(|_| Issue::Unreadable)?;
        // firewalld also supports combined zones built from directories.
        // A plain XML file is not the entire policy in that case.
        match zones.child(name.as_ref(), false, false) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => return Err(Issue::Protected),
        }
        let file = format!("{name}.xml");
        let local = plain(&zones, &file, gid, ZONE_LIMIT)?;
        let is_local = local.is_some();
        let (text, version) = if let Some(pair) = local {
            pair
        } else {
            let distribution = Directory::open(vendor, uid).map_err(|_| Issue::Unreadable)?;
            plain(&distribution, &file, gid, ZONE_LIMIT)?.ok_or(Issue::Unreadable)?
        };
        // firewalld may create its own .old on a persistent update. Do not
        // let it follow a link or overwrite a private or unrelated document.
        let old = plain(&zones, &format!("{file}.old"), gid, ZONE_LIMIT)?;
        let previous = old.as_ref().map_or("", |(_, stamp)| stamp.as_str());
        let backup_ok = old
            .as_ref()
            .is_none_or(|(data, _)| xml::parse(data).is_ok_and(|p| p.editable));
        zones.verify().map_err(|_| Issue::Stale)?;
        let doc = xml::parse(&text)?;
        let context = proof::content(&base, Some(&doc.context));
        let revision = proof::content(&context, Some(&format!("{is_local}.{version}.{previous}")));
        Ok(Self {
            name: name.to_owned(),
            keys: doc.keys,
            revision,
            context,
            editable: doc.editable && backup_ok,
        })
    }
}
