#!/usr/bin/env bash
# NiriDesk · Shared PCI GPU Topology Classifier Library (Zero-Python)
# Responsibility: Single source of truth for `read_sysfs_line` and `classify_pci_gpu_kind`,
#   shared by `tools/niri-render-guard.sh` and `niri/scripts/gpu-run` so Intel, AMD (including
#   Ryzen APUs on non-`00` buses with >2GiB UMA carveouts), and NVIDIA classification never drifts.
# Does NOT touch: Compositor configs, DRM device handles, or runtime-suspended GPU state.
# Safety Invariant: Read-only sysfs attribute inspection only; never opens `/dev/dri/*` or wakes
#   runtime-suspended discrete GPUs. Safe to source under `set -euo pipefail` or `set -uo pipefail`.

# Read the first line of a sysfs file without spawning a subprocess or failing on missing nodes.
read_sysfs_line() {
    local file="$1"
    local val=""
    if [[ -r "${file}" ]]; then
        IFS= read -r val < "${file}" || true
    fi
    printf '%s' "${val}"
}

# Sets CLASSIFIED_GPU_KIND to "igpu" or "dgpu" and CLASSIFIED_GPU_IS_IGPU to 1 or 0.
# Arguments: <pci_slot> <sysfs_device_dir> <vendor_hex_lower> <device_hex_lower> <driver_name> <pci_root_dir>
# shellcheck disable=SC2034 # output globals read by sourcing callers
CLASSIFIED_GPU_KIND="dgpu"
CLASSIFIED_GPU_IS_IGPU=0

classify_pci_gpu_kind() {
    local slot="$1"
    local sys_dev="$2"
    local vendor_lower="$3"
    local device_lower="$4"
    local drv_name="$5"
    local pci_root="$6"

    CLASSIFIED_GPU_KIND="dgpu"
    CLASSIFIED_GPU_IS_IGPU=0

    # NVIDIA GPUs (`nvidia` / `nouveau`) on x86_64 are always discrete.
    if [[ "${vendor_lower}" == "0x10de" || "${drv_name}" == "nvidia" || "${drv_name}" == "nouveau" ]]; then
        return 0
    fi

    local bdf_rest domain bus bus_lower dev_fn dev bdf_prefix slot_lower
    bdf_rest="${slot#*:}"
    domain="${slot%%:*}"
    bus="${bdf_rest%%:*}"
    bus_lower="${bus,,}"
    dev_fn="${bdf_rest#*:}"
    dev="${dev_fn%%.*}"
    bdf_prefix="${domain}:${bus}:${dev}."
    slot_lower="${slot,,}"

    local real_dev parent_dir parent_name parent_class parent_vendor on_root_bus
    real_dev="$(readlink -f -- "${sys_dev}" 2>/dev/null || printf '%s' "${sys_dev}")"
    parent_dir="${real_dev%/*}"
    parent_name="${parent_dir##*/}"
    parent_class="$(read_sysfs_line "${parent_dir}/class")"
    parent_vendor="$(read_sysfs_line "${parent_dir}/vendor")"
    parent_vendor="${parent_vendor,,}"
    on_root_bus=0
    # A generic bus directory such as /sys/bus/pci is not a root
    # complex. The root node must identify this exact domain and bus.
    if [[ -z "${parent_class}" && "${parent_name,,}" == "pci${domain,,}:${bus_lower}" ]]; then
        on_root_bus=1
    fi

    # Keep this in sync with hardware/gpu_discover.rs. Querying PCIe link
    # attributes can resume a device. Use topology and file names only.
    # Intel (`0x8086`): integrated processor graphics (`i915` or `xe`) sit on bus `00` / root complex;
    # discrete Intel Arc GPUs always sit behind PCIe bridges on non-`00` buses.
    if [[ "${vendor_lower}" == "0x8086" ]]; then
        if [[ "${bus_lower}" == "00" ]] || (( on_root_bus == 1 )); then
            CLASSIFIED_GPU_KIND="igpu"
            CLASSIFIED_GPU_IS_IGPU=1
        fi
        return 0
    fi

    # AMD (`0x1002` / `amdgpu` / `radeon`): handle Ryzen APUs on non-`00` buses with >2GiB UMA carveout.
    if [[ "${vendor_lower}" == "0x1002" || "${drv_name}" == "amdgpu" || "${drv_name}" == "radeon" ]]; then
        if [[ "${bus_lower}" == "00" ]] || (( on_root_bus == 1 )); then
            CLASSIFIED_GPU_KIND="igpu"
            CLASSIFIED_GPU_IS_IGPU=1
            return 0
        fi

        # Modern Ryzen APUs share `<domain>:<bus>:<dev>.*` behind an internal NBIO bridge with `0x1022`
        # SoC functions (PSP/CCP, USB xHCI, ACP, Azalia Audio), regardless of bus number or VRAM carveout.
        local sib sib_base sib_vendor
        for sib in "${parent_dir}/${bdf_prefix}"* "${pci_root}/${bdf_prefix}"*; do
            [[ -d "${sib}" ]] || continue
            sib_base="${sib##*/}"
            [[ "${sib_base,,}" == "${slot_lower}" ]] && continue
            sib_vendor="$(read_sysfs_line "${sib}/vendor")"
            if [[ "${sib_vendor,,}" == "0x1022" ]]; then
                CLASSIFIED_GPU_KIND="igpu"
                CLASSIFIED_GPU_IS_IGPU=1
                return 0
            fi
        done

        if [[ "${parent_vendor}" == "0x1002" ]] || [[ -e "${real_dev}/pcie_bw" || -e "${real_dev}/pp_dpm_pcie" ]]; then
            return 0
        fi

        case "${device_lower}" in
            0x15dd|0x15d8|0x1636|0x1638|0x164c|0x163f|0x1435|0x1681|0x1506|0x15bf|0x15c8|0x164e|0x13c0|0x150e|0x1114|0x1586)
                CLASSIFIED_GPU_KIND="igpu"
                CLASSIFIED_GPU_IS_IGPU=1
                return 0
                ;;
        esac

        return 0
    fi

    if [[ "${bus_lower}" == "00" ]]; then
        # shellcheck disable=SC2034 # read by sourcing callers
        CLASSIFIED_GPU_KIND="igpu"
        # shellcheck disable=SC2034 # read by sourcing callers
        CLASSIFIED_GPU_IS_IGPU=1
    fi
}
