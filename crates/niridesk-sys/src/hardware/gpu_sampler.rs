//! Live GPU readings. Refresh the passive inventory whenever the monitor is
//! sampled. Drop per-card deltas on hotplug, rebind, PM gaps, or missing data.
//! No polling thread and no control over the driver's power policy here.

use super::gpu_discover::discover_gpus;
use super::gpu_power::may_poll;
use super::gpu_telemetry::{
    compute_fdinfo_engine_utilization, find_first_hwmon, query_nvidia_smi_fallback, query_xe_gpu,
    read_gpu_clocks_and_profile, read_gpu_hwmon_temps, read_gpu_max_fan_rpm,
    scan_drm_fdinfo_by_pdev,
};
use super::types::{
    DrmFdinfoSnapshot, EnergyReading, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry,
    read_u64_sysfs,
};
use crate::fs_safe::runtime_power::State;
use std::{collections::HashMap, fs, os::unix::fs::MetadataExt, time::Instant};

#[derive(Default)]
pub(super) struct GpuSampler {
    gpus: Vec<GpuDeviceInfo>,
    identities: HashMap<String, (u64, u64)>,
    prev_gpu_energy: HashMap<String, EnergyReading>,
    prev_gpu_fdinfo: HashMap<String, DrmFdinfoSnapshot>,
}

impl GpuSampler {
    pub(super) fn gpus(&self) -> &[GpuDeviceInfo] {
        &self.gpus
    }

    fn refresh(&mut self, next: Vec<GpuDeviceInfo>) {
        // cardN, renderDM, and even the PCI address can all be reused.
        // Keep an unaffected card's history when a different eGPU changes.
        let mut ids = HashMap::new();
        for gpu in &next {
            if let Ok(meta) = fs::metadata(&gpu.sysfs_device_path) {
                ids.insert(gpu.pci_bdf.clone(), (meta.dev(), meta.ino()));
            }
        }
        let unchanged = |bdf: &String| {
            ids.contains_key(bdf)
                && self.identities.get(bdf) == ids.get(bdf)
                && next
                    .iter()
                    .any(|gpu| gpu.pci_bdf == *bdf && self.gpus.contains(gpu))
        };
        self.prev_gpu_energy.retain(|bdf, _| unchanged(bdf));
        self.prev_gpu_fdinfo.retain(|bdf, _| unchanged(bdf));
        self.identities = ids;
        self.gpus = next;
    }

    fn fdinfo(&self) -> HashMap<String, DrmFdinfoSnapshot> {
        let selected: Vec<_> = self
            .gpus
            .iter()
            .filter(|gpu| may_poll(&gpu.sysfs_device_path))
            .cloned()
            .collect();
        if selected.is_empty() {
            return HashMap::new();
        }
        scan_drm_fdinfo_by_pdev(&selected)
    }

    pub(super) fn prime(&mut self) {
        self.refresh(discover_gpus());
        let all_fdinfo = self.fdinfo();
        let now = Instant::now();
        for gpu in &self.gpus {
            if !may_poll(&gpu.sysfs_device_path) {
                continue;
            }
            if let Some(hwmon) = find_first_hwmon(&gpu.sysfs_device_path)
                && let Some(uj) = read_u64_sysfs(&hwmon.join("energy1_input"))
            {
                self.prev_gpu_energy.insert(
                    gpu.pci_bdf.clone(),
                    EnergyReading {
                        energy_uj: uj,
                        at: now,
                    },
                );
            }
            if let Some(snap) = all_fdinfo.get(&gpu.pci_bdf) {
                let mut stamped = snap.clone();
                stamped.sample_at = Some(now);
                self.prev_gpu_fdinfo.insert(gpu.pci_bdf.clone(), stamped);
            }
        }
    }

    pub(super) fn sample(&mut self) -> Vec<GpuTelemetry> {
        self.refresh(discover_gpus());
        let fdinfo_map = self.fdinfo();
        self.capture(&fdinfo_map)
    }

    fn capture(&mut self, fdinfo_map: &HashMap<String, DrmFdinfoSnapshot>) -> Vec<GpuTelemetry> {
        let now = Instant::now();
        let mut out = Vec::with_capacity(self.gpus.len());

        for gpu in &self.gpus {
            let still_present = fs::metadata(&gpu.sysfs_device_path).is_ok_and(|meta| {
                self.identities.get(&gpu.pci_bdf) == Some(&(meta.dev(), meta.ino()))
            });
            if !still_present || !may_poll(&gpu.sysfs_device_path) {
                self.prev_gpu_energy.remove(&gpu.pci_bdf);
                self.prev_gpu_fdinfo.remove(&gpu.pci_bdf);
                out.push(GpuTelemetry {
                    info: gpu.clone(),
                    runtime_suspended: (State::read(&gpu.sysfs_device_path) == State::Suspended)
                        .then_some(true),
                    busy_percent: None,
                    engines: GpuEngineUtilization::default(),
                    vram_total_bytes: 0,
                    vram_used_bytes: 0,
                    sysmem_used_bytes: 0,
                    act_freq_mhz: 0,
                    cur_freq_mhz: 0,
                    max_freq_mhz: 0,
                    power_profile: None,
                    power_watts: None,
                    power_cap_watts: None,
                    pkg_temp_c: None,
                    vram_temp_c: None,
                    fan_rpm: None,
                });
                continue;
            }

            // 1. Exact VRAM total & used (`xe` unprivileged ioctl or `amdgpu` sysfs)
            let (mut vram_total_bytes, mut vram_used_bytes, sysmem_used_bytes) = match gpu
                .driver
                .as_str()
            {
                "xe" => query_xe_gpu(gpu).unwrap_or((0, 0, 0)),
                "amdgpu" => {
                    let tot = read_u64_sysfs(&gpu.sysfs_device_path.join("mem_info_vram_total"))
                        .unwrap_or(0);
                    let used = read_u64_sysfs(&gpu.sysfs_device_path.join("mem_info_vram_used"))
                        .unwrap_or(0);
                    let gtt = read_u64_sysfs(&gpu.sysfs_device_path.join("mem_info_gtt_used"))
                        .unwrap_or(0);
                    (tot, used, gtt)
                }
                _ => (0, 0, 0),
            };

            // 2. True GPU engine utilization % via `/proc/<pid>/fdinfo/*` cycle or ns deltas
            let engines = if let Some(cur_fd) = fdinfo_map.get(&gpu.pci_bdf) {
                let mut cur_stamped = cur_fd.clone();
                cur_stamped.sample_at = Some(now);
                let eng = self
                    .prev_gpu_fdinfo
                    .get(&gpu.pci_bdf)
                    .and_then(|prev_fd| compute_fdinfo_engine_utilization(prev_fd, &cur_stamped));
                self.prev_gpu_fdinfo
                    .insert(gpu.pci_bdf.clone(), cur_stamped);
                eng
            } else {
                self.prev_gpu_fdinfo.remove(&gpu.pci_bdf);
                None
            };
            let mut busy_percent = engines.as_ref().map(GpuEngineUtilization::max_busy_percent);
            // AMD GPUs without fdinfo cycle/ns counters (or single-process setups) expose `gpu_busy_percent`.
            if gpu.driver == "amdgpu"
                && busy_percent.is_none_or(|v| v == 0.0)
                && may_poll(&gpu.sysfs_device_path)
                && let Some(pct) = read_u64_sysfs(&gpu.sysfs_device_path.join("gpu_busy_percent"))
                && pct <= 100
            {
                busy_percent = Some(pct as f32);
            }

            // 3. Frequencies & power_profile (`xe` `tile0/gt0/freq0/*` vs `i915` `gt/gt0/rps_*` vs `amdgpu` `pp_dpm_sclk`)
            let (mut act_freq_mhz, mut cur_freq_mhz, mut max_freq_mhz, power_profile) =
                read_gpu_clocks_and_profile(gpu);

            // 4. Hwmon temperatures, fan RPM, and real-time board power watts (`Δenergy1_input / Δt`)
            let mut pkg_temp_c = None;
            let mut vram_temp_c = None;
            let mut fan_rpm = None;
            let mut power_watts = None;
            let mut power_cap_watts = None;

            // Drop, then reinsert only on a complete current sample. A
            // disappearing hwmon node must not contaminate a new energy counter.
            let previous_energy = self.prev_gpu_energy.remove(&gpu.pci_bdf);
            if may_poll(&gpu.sysfs_device_path)
                && let Some(hwmon) = find_first_hwmon(&gpu.sysfs_device_path)
            {
                let (pkg, vram) = read_gpu_hwmon_temps(&hwmon);
                pkg_temp_c = pkg;
                vram_temp_c = vram;
                fan_rpm = read_gpu_max_fan_rpm(&hwmon);
                power_cap_watts = read_u64_sysfs(&hwmon.join("power1_cap"))
                    .map(|uw| uw as f64 / 1_000_000.0)
                    .filter(|w| w.is_finite() && *w > 0.0)
                    .map(|w| w as f32);

                if let Some(cur_uj) = read_u64_sysfs(&hwmon.join("energy1_input")) {
                    if let Some(prev) = previous_energy {
                        let dt = now.saturating_duration_since(prev.at).as_secs_f64();
                        if dt >= 0.005 && cur_uj >= prev.energy_uj {
                            let watts = ((cur_uj - prev.energy_uj) as f64 / 1_000_000.0) / dt;
                            if watts.is_finite() {
                                power_watts = Some(watts as f32);
                            }
                        }
                    }
                    self.prev_gpu_energy.insert(
                        gpu.pci_bdf.clone(),
                        EnergyReading {
                            energy_uj: cur_uj,
                            at: now,
                        },
                    );
                } else if let Some(uw) = read_u64_sysfs(&hwmon.join("power1_average"))
                    .or_else(|| read_u64_sysfs(&hwmon.join("power1_input")))
                {
                    let watts = uw as f64 / 1_000_000.0;
                    if watts.is_finite() {
                        power_watts = Some(watts as f32);
                    }
                }
            }

            // Revalidate all proprietary NVIDIA devices before invoking
            // an external tool that might enumerate more than the requested card.
            if gpu.driver == "nvidia"
                && let Some(nv) = query_nvidia_smi_fallback(&gpu.pci_bdf)
            {
                busy_percent = nv.busy_percent.or(busy_percent);
                vram_total_bytes = nv.vram_total_bytes;
                vram_used_bytes = nv.vram_used_bytes;
                act_freq_mhz = nv.cur_freq_mhz;
                cur_freq_mhz = nv.cur_freq_mhz;
                max_freq_mhz = nv.max_freq_mhz;
                power_watts = nv.power_watts;
                power_cap_watts = nv.power_cap_watts;
                pkg_temp_c = nv.temp_c;
            }

            out.push(GpuTelemetry {
                info: gpu.clone(),
                runtime_suspended: Some(false),
                busy_percent,
                engines: engines.unwrap_or_default(),
                vram_total_bytes,
                vram_used_bytes,
                sysmem_used_bytes,
                act_freq_mhz,
                cur_freq_mhz,
                max_freq_mhz,
                power_profile,
                power_watts,
                power_cap_watts,
                pkg_temp_c,
                vram_temp_c,
                fan_rpm,
            });
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use crate::hardware::gpu_discover::discover_gpus_in;
    use std::os::unix::fs::symlink;

    #[test]
    fn pci_directory_prefix_is_not_evidence_of_root_attachment() {
        use crate::hardware::{GpuKind, classify_gpu_kind};
        let root = SocketWorkspace::new().unwrap();
        let id = "0005:9c:00.0";
        let card = root.join("class/drm/card7");
        fs::create_dir_all(&card).unwrap();
        let dev = root.join("pci").join(id);
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("vendor"), "0x1002").unwrap();
        fs::write(dev.join("device"), "0xffff").unwrap();
        symlink(&dev, card.join("device")).unwrap();
        let info = discover_gpus_in(&root.join("class/drm"), &root, &root).remove(0);
        assert_eq!(classify_gpu_kind(&info), GpuKind::Discrete);
        let sibling = root.join("pci/0005:9c:00.3");
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("vendor"), "0x1022").unwrap();
        assert_eq!(classify_gpu_kind(&info), GpuKind::Integrated);
        fs::rename(root.join("pci"), root.join("pci0005:9c")).unwrap();
        fs::remove_file(card.join("device")).unwrap();
        fs::remove_file(root.join("pci0005:9c/0005:9c:00.3/vendor")).unwrap();
        symlink(root.join("pci0005:9c").join(id), card.join("device")).unwrap();
        assert_eq!(classify_gpu_kind(&info), GpuKind::Integrated);
    }

    #[test]
    fn passive_inventory_retains_sleepers_and_never_carries_baselines_across_replacement() {
        let root = SocketWorkspace::new().unwrap();
        let id = "0007:36:0b.3";
        let dev = root.join(id);
        let class = root.join("class/drm");
        let ports = class.join("card31-DP-9");
        let card = class.join("card31");
        fs::create_dir_all(&ports).unwrap();
        fs::create_dir_all(&card).unwrap();
        fs::write(ports.join("status"), "connected").unwrap();
        symlink(&dev, card.join("device")).unwrap();
        let prepare = || {
            fs::create_dir_all(dev.join("power")).unwrap();
            fs::create_dir_all(dev.join("hwmon/hwmon19")).unwrap();
            fs::write(dev.join("hwmon/hwmon19/energy1_input"), "33400").unwrap();
            fs::write(dev.join("power/control"), "on\n").unwrap();
            fs::write(dev.join("device"), "0x9944").unwrap();
            fs::write(dev.join("vendor"), "0x1002").unwrap();
            fs::write(dev.join("gpu_busy_percent"), "31\n").unwrap();
            symlink("../drivers/amdgpu", dev.join("driver")).unwrap();
        };
        prepare();
        let inventory = || discover_gpus_in(&class, &root.join("nodes"), &root);
        assert_eq!(inventory()[0].model_name, "AMD Radeon (9944)");
        fs::write(
            root.join(format!("+pci:{id}")),
            "E:ID_MODEL_FROM_DATABASE=Some\u{202e}  new\tseries\n",
        )
        .unwrap();
        let mut s = GpuSampler::default();
        s.refresh(inventory());
        assert_eq!(s.gpus.len(), 1);
        assert_eq!(s.gpus[0].model_name, "Some new series");
        assert!(!s.gpus[0].has_connected_display);
        let fdinfo = HashMap::from([(id.to_string(), DrmFdinfoSnapshot::default())]);
        let missing = s.capture(&fdinfo);
        assert_eq!(missing[0].runtime_suspended, None);
        assert_eq!(missing[0].usage_percent(), None);
        assert_eq!(missing[0].power_watts, None);
        assert!(s.prev_gpu_energy.is_empty());
        let runtime = dev.join("power/runtime_status");
        fs::write(&runtime, "active").unwrap();
        s.refresh(inventory());
        assert!(s.gpus[0].has_connected_display);
        let active = s.capture(&fdinfo);
        assert_eq!(active[0].runtime_suspended, Some(false));
        assert_eq!(active[0].busy_percent, Some(31.0));
        fs::write(dev.join("gpu_busy_percent"), "0\n").unwrap();
        assert_eq!(s.capture(&fdinfo)[0].usage_percent(), Some(0.0));
        fs::write(dev.join("gpu_busy_percent"), "255\n").unwrap();
        assert_eq!(s.capture(&fdinfo)[0].usage_percent(), None);
        assert_eq!(s.prev_gpu_energy.len(), 1);
        assert_eq!(s.prev_gpu_fdinfo.len(), 1);
        fs::rename(&dev, root.join("old")).unwrap();
        prepare();
        fs::write(&runtime, "active").unwrap();
        // Same address, name, vendor, device ID, driver and class node.
        assert_eq!(s.gpus, inventory());
        assert_eq!(s.capture(&fdinfo)[0].runtime_suspended, None);
        assert!(s.prev_gpu_energy.is_empty() && s.prev_gpu_fdinfo.is_empty());
        s.refresh(inventory());
        assert_eq!(s.capture(&fdinfo)[0].power_watts, None);
        fs::write(&runtime, "suspended").unwrap();
        let asleep = s.capture(&fdinfo);
        assert_eq!(asleep[0].runtime_suspended, Some(true));
        assert_eq!(asleep[0].usage_percent(), None);
        assert_eq!(asleep[0].power_watts, None);
        assert!(s.prev_gpu_energy.is_empty() && s.prev_gpu_fdinfo.is_empty());
        s.refresh(inventory());
        assert!(!s.gpus[0].has_connected_display);
        fs::remove_file(card.join("device")).unwrap();
        s.refresh(inventory());
        assert!(s.gpus.is_empty());
    }
}
