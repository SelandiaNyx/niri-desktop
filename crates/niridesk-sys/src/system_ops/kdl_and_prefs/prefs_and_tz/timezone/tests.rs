//! Private tzdata and /etc stand-ins. No access to the host zone files,
//! timedated, a real authorization prompt, or a user session.

use std::fs;
use std::os::unix::fs::symlink;

use super::super::tests::TempDir;
use super::files::{ZoneFiles, identifier};

pub(super) struct Fixture(TempDir);

fn bytes(offset: u8) -> Vec<u8> {
    // A minimal version-1 TZif, one local-time type and no transitions.
    let mut data = vec![0; 44];
    data[..4].copy_from_slice(b"TZif");
    data[39] = 1;
    data[43] = 4;
    data.extend_from_slice(&[0, 0, 0, offset, 0, 0, b'U', b'T', b'C', 0]);
    data
}

impl Fixture {
    pub(super) fn new() -> Self {
        let item = Self(TempDir::new("zone-fixture"));
        let files = item.files();
        fs::create_dir_all(files.root.join("Region")).unwrap();
        fs::create_dir_all(files.root.join("Other")).unwrap();
        fs::create_dir_all(&files.etc).unwrap();
        fs::write(files.root.join("UTC"), bytes(0)).unwrap();
        fs::write(files.root.join("Region/City"), bytes(1)).unwrap();
        symlink("../Region/City", files.root.join("Other/Alias")).unwrap();
        item
    }
    pub(super) fn files(&self) -> ZoneFiles {
        ZoneFiles {
            root: self.0.path().join("usr/share/zoneinfo"),
            etc: self.0.path().join("etc"),
        }
    }
    pub(super) fn link(&self, name: &str) {
        let files = self.files();
        let staged = files.etc.join("test.new");
        symlink(files.root.join(name), &staged).unwrap();
        fs::rename(staged, files.etc.join("localtime")).unwrap();
    }
    pub(super) fn copy(&self, name: &str, hint: &str) {
        let files = self.files();
        let staged = files.etc.join("test.new");
        fs::copy(files.root.join(name), &staged).unwrap();
        fs::rename(staged, files.etc.join("localtime")).unwrap();
        fs::write(files.etc.join("timezone"), format!("{hint}\n")).unwrap();
    }
}

#[test]
fn alias_name_and_relative_target_are_preserved_without_resolving_outside_install() {
    let item = Fixture::new();
    let files = item.files();
    assert_eq!(files.observe().name(), Some("UTC"));
    symlink(
        "../usr/share/zoneinfo/Other/Alias",
        files.etc.join("localtime"),
    )
    .unwrap();
    assert_eq!(files.observe().name(), Some("Other/Alias"));
    item.link("Other/Alias");
    assert!(files.observe().can_change());
    assert_eq!(files.observe().name(), Some("Other/Alias"));
    item.link("Not/AZone");
    assert!(!files.observe().can_change());
    assert_eq!(files.observe().name(), None);
    let escaped = files.etc.join("external");
    fs::write(&escaped, bytes(0)).unwrap();
    symlink(escaped, files.root.join("Outside")).unwrap();
    item.link("Outside");
    assert_eq!(files.observe().name(), None);
    assert!(!files.valid("Outside"));
}

#[test]
fn copied_localtime_requires_matching_hint_and_is_never_overwritten() {
    let item = Fixture::new();
    item.copy("UTC", "Other/Alias");
    assert_eq!(item.files().observe().name(), None);
    item.copy("UTC", "UTC");
    let observed = item.files().observe();
    assert_eq!(observed.name(), Some("UTC"));
    assert!(!observed.can_change());
}

#[test]
fn files_must_be_bounded_regular_tzif_and_canonical_identifiers() {
    let item = Fixture::new();
    let files = item.files();
    let path = files.root.join("Bad");
    let mut malformed = bytes(0);
    malformed[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
    for data in [
        b"TZif".to_vec(),
        vec![0; 512],
        malformed,
        vec![0; 1024 * 1024 + 1],
    ] {
        fs::write(&path, data).unwrap();
        assert!(!files.valid("Bad"));
    }
    assert_eq!(identifier(" UTC "), Some("UTC"));
    for name in [
        "UTC\n",
        "UTC\u{a0}",
        "/UTC",
        "../UTC",
        "posix/UTC",
        "right/UTC",
        "localtime",
        "posixrules",
    ] {
        assert!(identifier(name).is_none());
    }
}

#[test]
fn available_names_merge_all_supported_indexes_with_bounded_directory_fallback() {
    let item = Fixture::new();
    let files = item.files();
    assert_eq!(files.list(), ["Other/Alias", "Region/City", "UTC"]);
    fs::write(
        files.root.join("tzdata.zi"),
        "Z Region/City -\nL Region/City Other/Alias\nZ Bad\n",
    )
    .unwrap();
    fs::write(files.root.join("zone.tab"), "XX\t+00\tRegion/Older\n").unwrap();
    fs::write(files.root.join("zone1970.tab"), "XX\t+00\tRegion/Newer\n").unwrap();
    for name in ["Region/Older", "Region/Newer"] {
        fs::write(files.root.join(name), bytes(3)).unwrap();
    }
    let zones = files.list();
    assert_eq!(
        zones,
        [
            "Other/Alias",
            "Region/City",
            "Region/Newer",
            "Region/Older",
            "UTC"
        ]
    );
    assert!(zones.iter().all(|name| files.valid(name)));
}

#[test]
fn modern_tzif_requires_both_blocks_an_in_range_type_and_a_footer() {
    let item = Fixture::new();
    let files = item.files();
    let path = files.root.join("Modern");
    for version in b"234" {
        let mut section = bytes(0);
        section[4] = *version;
        fs::write(&path, &section).unwrap();
        assert!(!files.valid("Modern"));
        let mut dual = section.repeat(2);
        dual.extend_from_slice(b"\nUTC0\n");
        fs::write(&path, &dual).unwrap();
        assert!(files.valid("Modern"));
        dual[section.len() + 49] = 42;
        fs::write(&path, &dual).unwrap();
        assert!(!files.valid("Modern"));
    }
    fs::remove_file(path).unwrap();
    fs::write(files.root.join("tzdata.zi"), "Z Removed/Zone -\n").unwrap();
    assert!(files.list().iter().any(|name| name == "Region/City"));
}
