//! Curated regional Arch Linux HTTPS mirror presets and in-memory mirrorlist merge helpers.
//!
//! Never writes `/etc/pacman.d/mirrorlist` silently; only mutates in-memory documents.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::arch_mirrors_bundle::{ArchMirrorEntry, ArchMirrorlistDocument, MirrorProbeStatus};

// ============================================================================
// 3. Curated Arch Regional Mirror Presets
// ============================================================================

/// Universal regional Arch Linux official mirror groups for one-click onboarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorRegionPreset {
    ChinaMainland,
    GlobalFastly,
    AsiaPacific,
    Europe,
    NorthAmerica,
}

/// One curated mirror entry within a [`MirrorRegionPresetSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MirrorPresetUrl {
    pub label: &'static str,
    pub url: &'static str,
}

/// Static descriptor for a regional Arch Linux mirror preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MirrorRegionPresetSpec {
    pub preset: MirrorRegionPreset,
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub region_header: &'static str,
    pub mirrors: &'static [MirrorPresetUrl],
}

const CHINA_MAINLAND_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "USTC (China)",
        url: "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "TUNA (China)",
        url: "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "BFSU (China)",
        url: "https://mirrors.bfsu.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "NJU (China)",
        url: "https://mirror.nju.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Aliyun (China)",
        url: "https://mirrors.aliyun.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Tencent (China)",
        url: "https://mirrors.cloud.tencent.com/archlinux/$repo/os/$arch",
    },
];

const GLOBAL_FASTLY_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "Fastly Global CDN",
        url: "https://fastly.mirror.pkgbuild.com/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Arch GeoMirror",
        url: "https://geo.mirror.pkgbuild.com/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Rackspace Global",
        url: "https://mirror.rackspace.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Kernel.org",
        url: "https://mirrors.kernel.org/archlinux/$repo/os/$arch",
    },
];

const ASIA_PACIFIC_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "Japan (Yamagata Univ.)",
        url: "https://ftp.yz.yamagata-u.ac.jp/pub/linux/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Japan (JAIST)",
        url: "https://ftp.jaist.ac.jp/pub/Linux/ArchLinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Singapore (NUS)",
        url: "https://download.nus.edu.sg/mirror/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Taiwan (NCHC)",
        url: "https://free.nchc.org.tw/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Hong Kong (xTom)",
        url: "https://mirror.xtom.com.hk/archlinux/$repo/os/$arch",
    },
];

const EUROPE_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "Germany (FAU)",
        url: "https://ftp.fau.de/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Germany (Hetzner)",
        url: "https://mirror.hetzner.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Netherlands (Leaseweb)",
        url: "https://mirror.nl.leaseweb.net/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "France (OVH)",
        url: "https://archlinux.mirrors.ovh.net/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "United Kingdom (Bytemark)",
        url: "https://mirror.bytemark.co.uk/archlinux/$repo/os/$arch",
    },
];

const NORTH_AMERICA_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "United States (MIT)",
        url: "https://mirrors.mit.edu/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "United States (Rackspace)",
        url: "https://mirror.rackspace.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "United States (Kernel.org)",
        url: "https://mirrors.kernel.org/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Canada (Waterloo CS Club)",
        url: "https://mirror.csclub.uwaterloo.ca/archlinux/$repo/os/$arch",
    },
];

const MIRROR_REGION_PRESETS: &[MirrorRegionPresetSpec] = &[
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::ChinaMainland,
        label_zh: "中国大陆高校与云镜像",
        label_en: "China Mainland",
        region_header: "China (NiriDesk Preset)",
        mirrors: CHINA_MAINLAND_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::GlobalFastly,
        label_zh: "全球 CDN 智能加速",
        label_en: "Global CDN",
        region_header: "Global (NiriDesk Preset)",
        mirrors: GLOBAL_FASTLY_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::AsiaPacific,
        label_zh: "亚太区域镜像",
        label_en: "Asia-Pacific",
        region_header: "Asia-Pacific (NiriDesk Preset)",
        mirrors: ASIA_PACIFIC_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::Europe,
        label_zh: "欧洲骨干镜像",
        label_en: "Europe",
        region_header: "Europe (NiriDesk Preset)",
        mirrors: EUROPE_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::NorthAmerica,
        label_zh: "北美镜像",
        label_en: "North America",
        region_header: "North America (NiriDesk Preset)",
        mirrors: NORTH_AMERICA_MIRRORS,
    },
];

/// Return all curated universal Arch Linux regional mirror presets.
pub fn curated_mirror_region_presets() -> &'static [MirrorRegionPresetSpec] {
    MIRROR_REGION_PRESETS
}

/// Prepend enabled mirrors from `preset` into `doc.entries`, deduplicating case-insensitively
/// by URL while preserving every existing mirror entry cleanly after the preset entries.
pub fn merge_mirror_preset_into_doc(
    doc: &ArchMirrorlistDocument,
    preset: MirrorRegionPreset,
) -> Vec<ArchMirrorEntry> {
    let Some(spec) = MIRROR_REGION_PRESETS.iter().find(|s| s.preset == preset) else {
        return doc.entries.clone();
    };

    let mut seen_urls = HashSet::with_capacity(spec.mirrors.len() + doc.entries.len());
    let mut merged = Vec::with_capacity(spec.mirrors.len() + doc.entries.len());

    for item in spec.mirrors {
        let key = item.url.to_ascii_lowercase();
        if seen_urls.insert(key) {
            merged.push(ArchMirrorEntry {
                id: merged.len(),
                url: item.url.to_string(),
                enabled: true,
                region_header: Some(spec.region_header.to_string()),
                comment_header: Some(item.label.to_string()),
                rtt_ms: None,
                probe_status: MirrorProbeStatus::Untested,
                probe_detail: None,
            });
        }
    }

    for existing in &doc.entries {
        let key = existing.url.to_ascii_lowercase();
        if seen_urls.insert(key) {
            let mut cloned = existing.clone();
            cloned.id = merged.len();
            merged.push(cloned);
        }
    }

    merged
}

