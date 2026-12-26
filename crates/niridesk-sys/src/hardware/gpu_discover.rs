//! Dynamic multi-vendor PCI GPU discovery and `GpuKind` classification (Intel `xe`/`i915`,
//! AMD `amdgpu` APU vs dGPU, NVIDIA, `nouveau`).
//!
//! Zero hardcoded PCI slot addresses; strictly read-only sysfs traversal.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::types::{
    GpuDeviceInfo, GpuKind, read_trimmed_sysfs, read_u64_sysfs, sanitize_display_name,
};

/// Auto-discover PCI DRM GPUs (`xe`, `i915`, `amdgpu`, `nouveau`), ordering connected discrete GPUs first.
pub fn discover_gpus() -> Vec<GpuDeviceInfo> {
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };

    let mut connector_connected: HashMap<String, bool> = HashMap::new();
    let mut cards: Vec<(String, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("card") {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                cards.push((name, entry.path()));
            } else if let Some((card_prefix, _conn)) = name.split_once('-')
                && read_trimmed_sysfs(&entry.path().join("status")).as_deref() == Some("connected")
            {
                connector_connected.insert(card_prefix.to_string(), true);
            }
        }
    }

    let mut out = Vec::new();
    for (card_name, sysfs_card_path) in cards {
        let sysfs_device_path = sysfs_card_path.join("device");
        if !sysfs_device_path.exists() {
            continue;
        }
        let pci_bdf = fs::read_link(&sysfs_device_path)
            .ok()
            .and_then(|p| {
                p.file_name()
                    .map(|s| sanitize_display_name(&s.to_string_lossy()))
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| card_name.clone());
        let driver = fs::read_link(sysfs_device_path.join("driver"))
            .ok()
            .and_then(|p| {
                p.file_name()
                    .map(|s| sanitize_display_name(&s.to_string_lossy()))
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "drm".into());
        let vendor_id = read_trimmed_sysfs(&sysfs_device_path.join("vendor"))
            .map(|v| sanitize_display_name(&normalize_pci_hex(&v)))
            .unwrap_or_default();
        let device_id = read_trimmed_sysfs(&sysfs_device_path.join("device"))
            .map(|v| sanitize_display_name(&normalize_pci_hex(&v)))
            .unwrap_or_default();

        let render_node = find_render_node(&sysfs_device_path);
        let has_connected_display = connector_connected
            .get(&card_name)
            .copied()
            .unwrap_or(false);
        let model_name = identify_gpu_model(&vendor_id, &device_id, &driver);

        out.push(GpuDeviceInfo {
            card_name,
            sysfs_card_path,
            sysfs_device_path,
            render_node,
            pci_bdf,
            vendor_id,
            device_id,
            driver,
            model_name,
            has_connected_display,
        });
    }

    out.sort_by(|a, b| {
        b.has_connected_display
            .cmp(&a.has_connected_display)
            .then_with(|| is_discrete_gpu(b).cmp(&is_discrete_gpu(a)))
            .then_with(|| a.card_name.cmp(&b.card_name))
    });
    out
}

/// Normalize a PCI hex identifier (e.g. `"0x8086"` or `"8086"`) into lowercase without `0x`.
fn normalize_pci_hex(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .to_ascii_lowercase()
}

/// Parse a Linux PCI BDF (`DDDD:BB:DD.F`, e.g. `0000:c4:00.0`) into `(domain, bus, dev, func)`.
pub fn parse_pci_bdf(bdf: &str) -> Option<(String, String, String, String)> {
    let trimmed = bdf.trim();
    let mut colon_parts = trimmed.split(':');
    let domain = colon_parts.next()?;
    let bus = colon_parts.next()?;
    let dev_fn = colon_parts.next()?;
    if colon_parts.next().is_some() {
        return None;
    }
    let (dev, func) = dev_fn.split_once('.')?;

    let valid_hex = |s: &str, min_len: usize, max_len: usize| {
        (min_len..=max_len).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
    };
    if !valid_hex(domain, 4, 8)
        || !valid_hex(bus, 2, 2)
        || !valid_hex(dev, 2, 2)
        || func.len() != 1
        || !matches!(func.as_bytes()[0], b'0'..=b'7')
    {
        return None;
    }

    Some((
        domain.to_ascii_lowercase(),
        bus.to_ascii_lowercase(),
        dev.to_ascii_lowercase(),
        func.to_ascii_lowercase(),
    ))
}

/// Format a PCI BDF (`0000:03:00.0`) into Mesa's `DRI_PRIME` selector (`pci-0000_03_00_0`).
pub fn format_dri_prime_pci_tag(pci_bdf: &str) -> Option<String> {
    let (domain, bus, dev, func) = parse_pci_bdf(pci_bdf)?;
    Some(format!("pci-{domain}_{bus}_{dev}_{func}"))
}

fn is_known_amd_apu_device_id(device_hex: &str) -> bool {
    matches!(
        device_hex,
        // Raven / Picasso / Renoir / Lucienne / Cezanne / Barcelo
        "15dd" | "15d8" | "1636" | "1638" | "164c"
        // Van Gogh / Steam Deck
        | "163f" | "1435"
        // Rembrandt / Mendocino / Phoenix / Hawk Point
        | "1681" | "1506" | "15bf" | "15c8"
        // Raphael / Granite Ridge (Ryzen 7000/9000 desktop iGPU)
        | "164e" | "13c0"
        // Strix Point / Krackan Point / Strix Halo (Ryzen AI 300 / Max)
        | "150e" | "1114" | "1586"
    )
}

/// Check if an AMD GPU shares `<domain>:<bus>:<dev>.*` with AMD SoC functions (`vendor=0x1022`,
/// e.g. PSP/CCP, xHCI USB, ACP, Azalia Audio), which uniquely identifies Ryzen APUs behind an
/// internal NBIO bridge regardless of bus number or BIOS UMA VRAM carveout size.
fn has_amd_soc_sibling_function(real_dev: &Path, bdf_dev_prefix: &str, self_bdf: &str) -> bool {
    let check_dir = |dir: &Path| -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.starts_with(bdf_dev_prefix) || name == self_bdf {
                continue;
            }
            if let Some(vendor) = read_trimmed_sysfs(&entry.path().join("vendor"))
                && normalize_pci_hex(&vendor) == "1022"
            {
                return true;
            }
        }
        false
    };

    if let Some(parent_dir) = real_dev.parent()
        && check_dir(parent_dir)
    {
        return true;
    }
    real_dev.starts_with("/sys") && check_dir(Path::new("/sys/bus/pci/devices"))
}

fn is_amd_internal_nbio_bridge(parent_dir: &Path, parent_vendor: Option<&str>) -> bool {
    if parent_vendor != Some("1022") {
        return false;
    }
    let Some(parent_name) = parent_dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        parse_pci_bdf(parent_name),
        Some((_, bus, dev, _)) if bus == "00" && matches!(dev.as_str(), "07" | "08")
    )
}

fn has_amd_discrete_sysfs_markers(real_dev: &Path, parent_vendor: Option<&str>) -> bool {
    // Navi 10/2x/3x discrete cards sit behind an AMD (`0x1002`) upstream/downstream PCIe switch.
    if parent_vendor == Some("1002") {
        return true;
    }
    if let Some(vram_vendor) = read_trimmed_sysfs(&real_dev.join("mem_info_vram_vendor"))
        && !vram_vendor.is_empty()
        && !vram_vendor.eq_ignore_ascii_case("unknown")
    {
        return true;
    }
    real_dev.join("pcie_bw").exists() || real_dev.join("pp_dpm_pcie").exists()
}

fn has_integrated_root_link(real_dev: &Path) -> bool {
    if let Some(max_w) = read_trimmed_sysfs(&real_dev.join("max_link_width"))
        && matches!(max_w.as_str(), "0" | "255")
    {
        return true;
    }
    let max_speed = read_trimmed_sysfs(&real_dev.join("max_link_speed"));
    let cur_speed = read_trimmed_sysfs(&real_dev.join("current_link_speed"));
    max_speed
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("unknown"))
        && cur_speed
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("unknown"))
}

/// Classify a discovered DRM GPU as integrated (`GpuKind::Integrated`) or discrete
/// (`GpuKind::Discrete`) across Intel (`i915`/`xe`), AMD (`amdgpu`/`radeon`), and NVIDIA
/// (`nvidia`/`nouveau`) without hardcoding PCI slots or waking runtime-suspended dGPUs.
pub fn classify_gpu_kind(gpu: &GpuDeviceInfo) -> GpuKind {
    let vendor = normalize_pci_hex(&gpu.vendor_id);
    let device = normalize_pci_hex(&gpu.device_id);
    let driver = gpu.driver.trim().to_ascii_lowercase();
    let parsed_bdf = parse_pci_bdf(&gpu.pci_bdf);
    let bus = parsed_bdf.as_ref().map(|(_, b, _, _)| b.as_str());

    if vendor == "10de" || matches!(driver.as_str(), "nvidia" | "nouveau") {
        return GpuKind::Discrete;
    }

    let real_dev = fs::canonicalize(&gpu.sysfs_device_path)
        .unwrap_or_else(|_| gpu.sysfs_device_path.clone());
    let sys_available = real_dev.is_dir();
    let parent_dir = real_dev.parent();
    let parent_class = parent_dir.and_then(|p| read_trimmed_sysfs(&p.join("class")));
    let parent_vendor = parent_dir
        .and_then(|p| read_trimmed_sysfs(&p.join("vendor")))
        .map(|v| normalize_pci_hex(&v));
    let on_pci_root_bus = parent_dir.is_some_and(|p| {
        parent_class.is_none()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("pci"))
    });

    if vendor == "8086" {
        if bus == Some("00")
            || (sys_available && (on_pci_root_bus || has_integrated_root_link(&real_dev)))
        {
            return GpuKind::Integrated;
        }
        return GpuKind::Discrete;
    }

    if vendor == "1002" || matches!(driver.as_str(), "amdgpu" | "radeon") {
        // 1. Legacy APUs directly on root bus `00` (e.g. `0000:00:01.0`)
        if bus == Some("00") || (sys_available && on_pci_root_bus) {
            return GpuKind::Integrated;
        }

        if sys_available {
            // 2. Modern AMD Ryzen APUs sit on a non-`00` internal bus (`0000:c4:00.0`, `0000:08:00.0`,
            //    etc.) alongside `0x1022` SoC functions (PSP/CCP, USB xHCI, ACP, Azalia Audio)
            //    under an internal NBIO bridge (`0000:00:08.1` / `0000:00:07.1`).
            if let Some((ref domain, ref b, ref dev, _)) = parsed_bdf {
                let prefix = format!("{domain}:{b}:{dev}.");
                let self_bdf = gpu.pci_bdf.trim().to_ascii_lowercase();
                if has_amd_soc_sibling_function(&real_dev, &prefix, &self_bdf) {
                    return GpuKind::Integrated;
                }
            }
            if let Some(p) = parent_dir
                && is_amd_internal_nbio_bridge(p, parent_vendor.as_deref())
            {
                return GpuKind::Integrated;
            }
            if has_integrated_root_link(&real_dev) {
                return GpuKind::Integrated;
            }
            // 3. Explicit discrete hardware signals prevent misclassifying 2 GiB dGPUs or cards
            //    on high-RAM systems (`vram_total <= gtt_total`) as APUs.
            if has_amd_discrete_sysfs_markers(&real_dev, parent_vendor.as_deref()) {
                return GpuKind::Discrete;
            }
        }

        if is_known_amd_apu_device_id(&device) {
            return GpuKind::Integrated;
        }

        if sys_available
            && let Some(vram_total) = read_u64_sysfs(&real_dev.join("mem_info_vram_total"))
            && vram_total > 0
        {
            const TWO_GIB: u64 = 2 * 1024 * 1024 * 1024;
            if vram_total <= TWO_GIB {
                return GpuKind::Integrated;
            }
            if let Some(gtt_total) = read_u64_sysfs(&real_dev.join("mem_info_gtt_total"))
                && gtt_total > 0
                && vram_total <= gtt_total
                && matches!(parent_vendor.as_deref(), None | Some("1022"))
            {
                return GpuKind::Integrated;
            }
        }

        return GpuKind::Discrete;
    }

    if bus == Some("00") {
        GpuKind::Integrated
    } else {
        GpuKind::Discrete
    }
}

/// Convenience predicate returning `true` when `gpu` is classified as a discrete GPU.
pub fn is_discrete_gpu(gpu: &GpuDeviceInfo) -> bool {
    classify_gpu_kind(gpu) == GpuKind::Discrete
}

pub(super) fn identify_gpu_model(vendor: &str, device: &str, driver: &str) -> String {
    let vendor = sanitize_display_name(vendor);
    let device = sanitize_display_name(device);
    let driver = sanitize_display_name(driver);
    match (vendor.as_str(), device.as_str()) {
        ("8086", "e20b") => "Intel Arc B580".into(),
        ("8086", "e20c") => "Intel Arc B570".into(),
        ("8086", "56a0") => "Intel Arc A770".into(),
        ("8086", "56a1") => "Intel Arc A750".into(),
        ("8086", "7d67" | "7d55" | "7d45") => "Intel Arrow Lake Graphics".into(),
        ("8086", _) if driver == "xe" => format!("Intel Arc Xe ({device})"),
        ("8086", _) => format!("Intel Graphics ({device})"),
        ("1002", _) => format!("AMD Radeon ({device})"),
        ("10de", _) => format!("NVIDIA GPU ({device})"),
        _ => format!("DRM GPU ({vendor}:{device})"),
    }
}

fn find_render_node(sysfs_device_path: &Path) -> Option<PathBuf> {
    let drm_dir = sysfs_device_path.join("drm");
    for entry in fs::read_dir(drm_dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("renderD")
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            let dev_node = PathBuf::from("/dev/dri").join(name);
            if dev_node.exists() {
                return Some(dev_node);
            }
        }
    }
    None
}

/// Guard checking `<device>/power/runtime_status` so suspended dGPUs are never woken by telemetry reads.
pub fn is_device_runtime_suspended(sysfs_device_path: &Path) -> bool {
    let Some(status) = read_trimmed_sysfs(&sysfs_device_path.join("power/runtime_status")) else {
        return false;
    };
    matches!(status.as_str(), "suspended" | "suspending")
}

