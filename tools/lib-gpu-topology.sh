#!/usr/bin/env bash
# Selandia Nyx · Shared PCI GPU Topology Classifier Library (Zero-Python)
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
    if [[ -z "${parent_class}" && "${parent_name}" == pci* ]]; then
        on_root_bus=1
    fi

    local max_link_width max_link_speed cur_link_speed integrated_link
    max_link_width="$(read_sysfs_line "${real_dev}/max_link_width")"
    max_link_speed="$(read_sysfs_line "${real_dev}/max_link_speed")"
    cur_link_speed="$(read_sysfs_line "${real_dev}/current_link_speed")"
    integrated_link=0
    if [[ "${max_link_width}" == "0" || "${max_link_width}" == "255" ]]; then
        integrated_link=1
    elif [[ "${max_link_speed,,}" == "unknown" && "${cur_link_speed,,}" == "unknown" ]]; then
        integrated_link=1
    fi

    # Intel (`0x8086`): integrated processor graphics (`i915` or `xe`) sit on bus `00` / root complex;
    # discrete Intel Arc GPUs always sit behind PCIe bridges on non-`00` buses.
    if [[ "${vendor_lower}" == "0x8086" ]]; then
        if [[ "${bus_lower}" == "00" ]] || (( on_root_bus == 1 || integrated_link == 1 )); then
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

        # Direct child of AMD internal NBIO bridge (`0000:00:07.*` / `0000:00:08.*`).
        if [[ "${parent_vendor}" == "0x1022" && "${parent_name,,}" =~ ^[0-9a-f]{4,8}:00:0[78]\.[0-7]$ ]]; then
            CLASSIFIED_GPU_KIND="igpu"
            CLASSIFIED_GPU_IS_IGPU=1
            return 0
        fi

        if (( integrated_link == 1 )); then
            CLASSIFIED_GPU_KIND="igpu"
            CLASSIFIED_GPU_IS_IGPU=1
            return 0
        fi

        # Explicit discrete GPU hardware proof prevents misclassifying 2GiB dGPUs or high-RAM setups.
        local vram_vendor
        vram_vendor="$(read_sysfs_line "${real_dev}/mem_info_vram_vendor")"
        if [[ "${parent_vendor}" == "0x1002" ]] || [[ -n "${vram_vendor}" && "${vram_vendor,,}" != "unknown" ]] || [[ -e "${real_dev}/pcie_bw" || -e "${real_dev}/pp_dpm_pcie" ]]; then
            return 0
        fi

        case "${device_lower}" in
            0x15dd|0x15d8|0x1636|0x1638|0x164c|0x163f|0x1435|0x1681|0x1506|0x15bf|0x15c8|0x164e|0x13c0|0x150e|0x1114|0x1586)
                CLASSIFIED_GPU_KIND="igpu"
                CLASSIFIED_GPU_IS_IGPU=1
                return 0
                ;;
        esac

        local vram_raw gtt_raw
        vram_raw="$(read_sysfs_line "${real_dev}/mem_info_vram_total")"
        gtt_raw="$(read_sysfs_line "${real_dev}/mem_info_gtt_total")"
        if [[ "${vram_raw}" =~ ^[0-9]+$ ]] && (( vram_raw > 0 )); then
            if (( vram_raw <= 2147483648 )); then
                CLASSIFIED_GPU_KIND="igpu"
                CLASSIFIED_GPU_IS_IGPU=1
            elif [[ "${gtt_raw}" =~ ^[0-9]+$ ]] && (( gtt_raw > 0 && vram_raw <= gtt_raw )) && [[ -z "${parent_vendor}" || "${parent_vendor}" == "0x1022" ]]; then
                CLASSIFIED_GPU_KIND="igpu"
                CLASSIFIED_GPU_IS_IGPU=1
            fi
        fi
        return 0
    fi

    if [[ "${bus_lower}" == "00" ]]; then
        # shellcheck disable=SC2034 # read by sourcing callers
        CLASSIFIED_GPU_KIND="igpu"
        # shellcheck disable=SC2034 # read by sourcing callers
        CLASSIFIED_GPU_IS_IGPU=1
    fi
}
