#!/usr/bin/env bash
# Selandia Nyx · Universal Zero-Python Niri render-drm-device Topology Guard
# Responsibility:
#   - Executed via systemd/niri.service.d/10-gpu-render-guard.conf (ExecStartPre) before Niri reads config.kdl.
#   - Manages ONLY the `// BEGIN SELANDIA-RENDER-GUARD` .. `// END SELANDIA-RENDER-GUARD` block in conf/render-guard.kdl
#     (initializes parent dir and file cleanly on fresh hosts when absent).
#   - Re-pins to the connected discrete GPU on multi-GPU hosts if PCIe topology shifts, and unpins on single-GPU hosts.
#   - Performs zero-duplication migration: strips any legacy SELANDIA-RENDER-GUARD block from sibling conf/local.kdl.
# Boundaries & Fault Isolation:
#   - Never touches user overrides in conf/local.kdl (outside legacy guard markers) or Studio binds in conf/custom-binds.kdl.
#   - Zero disk writes on normal boots when the managed marker block already matches.
#   - Non-fatal exit 0 with stderr warning on unexpected failure so Niri never fails to launch.
set -uo pipefail

BEGIN_MARKER="// BEGIN SELANDIA-RENDER-GUARD"
END_MARKER="// END SELANDIA-RENDER-GUARD"

dry_run=false
config_path="${XDG_CONFIG_HOME:-$HOME/.config}/niri/conf/render-guard.kdl"
guard_tmp_file=""

cleanup_guard_tmp() {
    if [[ -n "${guard_tmp_file}" && -e "${guard_tmp_file}" ]]; then
        rm -f -- "${guard_tmp_file}" 2>/dev/null || true
    fi
}
trap cleanup_guard_tmp EXIT INT TERM

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dry-run)
            dry_run=true
            shift
            ;;
        --config)
            if [[ $# -lt 2 ]]; then
                printf 'niri-render-guard: missing path after --config\n' >&2
                exit 2
            fi
            config_path="$2"
            shift 2
            ;;
        --config=*)
            config_path="${1#--config=}"
            shift
            ;;
        -h|--help)
            printf 'Usage: niri-render-guard.sh [--dry-run] [--config <path/to/render-guard.kdl>]\n'
            exit 0
            ;;
        *)
            printf 'niri-render-guard: unknown option: %s\n' "$1" >&2
            exit 2
            ;;
    esac
done

read_first_line() {
    local f="$1"
    local v=""
    if [[ -r "${f}" ]]; then
        IFS= read -r v < "${f}" || true
    fi
    printf '%s' "${v}"
}

# Sets CLASSIFIED_GPU_IS_IGPU to 1 (integrated) or 0 (discrete) without waking runtime-suspended GPUs.
CLASSIFIED_GPU_IS_IGPU=0
classify_pci_gpu_kind() {
    local slot="$1"
    local sys_dev="$2"
    local vendor_lower="$3"
    local device_lower="$4"
    local drv_name="$5"
    local pci_root="$6"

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
    parent_class="$(read_first_line "${parent_dir}/class")"
    parent_vendor="$(read_first_line "${parent_dir}/vendor")"
    parent_vendor="${parent_vendor,,}"
    on_root_bus=0
    if [[ -z "${parent_class}" && "${parent_name}" == pci* ]]; then
        on_root_bus=1
    fi

    local max_link_width max_link_speed cur_link_speed integrated_link
    max_link_width="$(read_first_line "${real_dev}/max_link_width")"
    max_link_speed="$(read_first_line "${real_dev}/max_link_speed")"
    cur_link_speed="$(read_first_line "${real_dev}/current_link_speed")"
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
            CLASSIFIED_GPU_IS_IGPU=1
        fi
        return 0
    fi

    # AMD (`0x1002` / `amdgpu` / `radeon`): handle Ryzen APUs on non-`00` buses with >2GiB UMA carveout.
    if [[ "${vendor_lower}" == "0x1002" || "${drv_name}" == "amdgpu" || "${drv_name}" == "radeon" ]]; then
        if [[ "${bus_lower}" == "00" ]] || (( on_root_bus == 1 )); then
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
            sib_vendor="$(read_first_line "${sib}/vendor")"
            if [[ "${sib_vendor,,}" == "0x1022" ]]; then
                CLASSIFIED_GPU_IS_IGPU=1
                return 0
            fi
        done

        # Direct child of AMD internal NBIO bridge (`0000:00:07.*` / `0000:00:08.*`).
        if [[ "${parent_vendor}" == "0x1022" && "${parent_name,,}" =~ ^[0-9a-f]{4,8}:00:0[78]\.[0-7]$ ]]; then
            CLASSIFIED_GPU_IS_IGPU=1
            return 0
        fi

        if (( integrated_link == 1 )); then
            CLASSIFIED_GPU_IS_IGPU=1
            return 0
        fi

        # Explicit discrete GPU hardware proof prevents misclassifying 2GiB dGPUs or high-RAM setups.
        local vram_vendor
        vram_vendor="$(read_first_line "${real_dev}/mem_info_vram_vendor")"
        if [[ "${parent_vendor}" == "0x1002" ]] || [[ -n "${vram_vendor}" && "${vram_vendor,,}" != "unknown" ]] || [[ -e "${real_dev}/pcie_bw" || -e "${real_dev}/pp_dpm_pcie" ]]; then
            return 0
        fi

        case "${device_lower}" in
            0x15dd|0x15d8|0x1636|0x1638|0x164c|0x163f|0x1435|0x1681|0x1506|0x15bf|0x15c8|0x164e|0x13c0|0x150e|0x1114|0x1586)
                CLASSIFIED_GPU_IS_IGPU=1
                return 0
                ;;
        esac

        local vram_raw gtt_raw
        vram_raw="$(read_first_line "${real_dev}/mem_info_vram_total")"
        gtt_raw="$(read_first_line "${real_dev}/mem_info_gtt_total")"
        if [[ "${vram_raw}" =~ ^[0-9]+$ ]] && (( vram_raw > 0 )); then
            if (( vram_raw <= 2147483648 )); then
                CLASSIFIED_GPU_IS_IGPU=1
            elif [[ "${gtt_raw}" =~ ^[0-9]+$ ]] && (( gtt_raw > 0 && vram_raw <= gtt_raw )) && [[ -z "${parent_vendor}" || "${parent_vendor}" == "0x1022" ]]; then
                CLASSIFIED_GPU_IS_IGPU=1
            fi
        fi
        return 0
    fi

    if [[ "${bus_lower}" == "00" ]]; then
        CLASSIFIED_GPU_IS_IGPU=1
    fi
}

strip_legacy_guard_from_sibling_local() {
    local target_real="$1"
    local sibling_local sibling_real local_raw prefix suffix local_updated local_dir local_mode
    sibling_local="$(dirname -- "${target_real}")/local.kdl"
    [[ -f "${sibling_local}" && -r "${sibling_local}" ]] || return 0
    sibling_real="$(readlink -f -- "${sibling_local}" 2>/dev/null || true)"
    [[ -n "${sibling_real}" && "${sibling_real}" != "${target_real}" ]] || return 0
    [[ -f "${sibling_real}" && -r "${sibling_real}" ]] || return 0

    local_raw="$(<"${sibling_real}")"
    if [[ "${local_raw}" != *"${BEGIN_MARKER}"*"${END_MARKER}"* ]]; then
        return 0
    fi

    if "${dry_run}"; then
        printf '[dry-run] Would strip legacy SELANDIA-RENDER-GUARD block from %s.\n' "${sibling_real}"
        return 0
    fi

    prefix="${local_raw%%"${BEGIN_MARKER}"*}"
    suffix="${local_raw#*"${END_MARKER}"}"
    suffix="${suffix#$'\r'}"
    suffix="${suffix#$'\n'}"

    if [[ -z "${suffix}" ]]; then
        local_updated="${prefix%"${prefix##*[![:space:]]}"}"
    else
        if [[ "${prefix}" == *$'\n\n' && "${suffix}" == $'\n'* ]]; then
            suffix="${suffix#$'\n'}"
        elif [[ -z "${prefix}" ]]; then
            while [[ "${suffix}" == $'\n'* ]]; do
                suffix="${suffix#$'\n'}"
            done
        fi
        local_updated="${prefix}${suffix}"
    fi

    local_dir="$(dirname -- "${sibling_real}")"
    local_mode="$(LC_ALL=C stat -c '%a' -- "${sibling_real}" 2>/dev/null || printf '644')"
    guard_tmp_file="$(mktemp "${local_dir}/.local.kdl.XXXXXX")" || return 0
    local write_ok=0
    if [[ -n "${local_updated}" ]]; then
        printf '%s\n' "${local_updated}" > "${guard_tmp_file}" && write_ok=1
    else
        : > "${guard_tmp_file}" && write_ok=1
    fi
    if (( write_ok == 1 )) && chmod "${local_mode}" -- "${guard_tmp_file}"; then
        mv -f -- "${guard_tmp_file}" "${sibling_real}" || rm -f -- "${guard_tmp_file}"
    else
        rm -f -- "${guard_tmp_file}"
    fi
    guard_tmp_file=""
}

guard_main() {
    local target_exists=true
    local real_path=""
    local original=""
    if [[ ! -e "${config_path}" ]]; then
        if [[ -L "${config_path}" ]]; then
            return 0
        fi
        target_exists=false
        if ! "${dry_run}"; then
            mkdir -p -- "$(dirname -- "${config_path}")" || return 0
        fi
        real_path="$(readlink -f -- "${config_path}" 2>/dev/null || printf '%s' "${config_path}")"
    else
        real_path="$(readlink -f -- "${config_path}")" || return 0
        [[ -f "${real_path}" && -r "${real_path}" ]] || return 0
        original="$(<"${real_path}")"
    fi

    local by_paths=()
    local discrete_flags=()
    local connected_flags=()
    local driver_names=()

    scan_drm_nodes() {
        by_paths=()
        discrete_flags=()
        connected_flags=()
        driver_names=()
        local dri_by_path_dir="${SELANDIA_DRI_BY_PATH_DIR:-/dev/dri/by-path}"
        local pci_sysfs_dir="${SELANDIA_PCI_SYSFS_DIR:-/sys/bus/pci/devices}"
        local entry base slot sys_dev pci_class vendor device is_igpu connected status_file drv_link drv_name
        [[ -d "${dri_by_path_dir}" ]] || return 0
        for entry in "${dri_by_path_dir}"/pci-*-render; do
            if [[ -n "${SELANDIA_DRI_BY_PATH_DIR:-}" ]]; then
                [[ -e "${entry}" ]] || continue
            else
                [[ -c "${entry}" ]] || continue
            fi
            base="${entry##*/}"
            slot="${base#pci-}"
            slot="${slot%-render}"
            [[ "${slot}" =~ ^[0-9a-fA-F]{4,8}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7]$ ]] || continue

            sys_dev="${pci_sysfs_dir}/${slot}"
            [[ -d "${sys_dev}" ]] || continue
            pci_class="$(read_first_line "${sys_dev}/class")"
            if [[ -n "${pci_class}" && "${pci_class}" != 0x03* ]]; then
                continue
            fi
            vendor="$(read_first_line "${sys_dev}/vendor")"
            device="$(read_first_line "${sys_dev}/device")"

            drv_name=""
            if [[ -L "${sys_dev}/driver" ]]; then
                drv_link="$(readlink -f -- "${sys_dev}/driver" 2>/dev/null || true)"
                drv_name="${drv_link##*/}"
            fi

            connected=0
            for status_file in "${sys_dev}"/drm/card*/card*-*/status; do
                [[ -r "${status_file}" ]] || continue
                if [[ "$(read_first_line "${status_file}")" == "connected" ]]; then
                    connected=1
                    break
                fi
            done

            classify_pci_gpu_kind "${slot}" "${sys_dev}" "${vendor,,}" "${device,,}" "${drv_name}" "${pci_sysfs_dir}"
            is_igpu="${CLASSIFIED_GPU_IS_IGPU}"

            by_paths+=("${entry}")
            discrete_flags+=("$((1 - is_igpu))")
            connected_flags+=("${connected}")
            driver_names+=("${drv_name}")
        done
    }

    scan_drm_nodes

    # Guard against early-boot udev/module-probe race where dGPU (e.g. xe) has not finished probing yet.
    if (( ${#by_paths[@]} <= 1 )) && [[ "${original}" == *"render-drm-device"* || -n "${SELANDIA_PREFERRED_RENDER_BY_PATH:-}" ]]; then
        if command -v udevadm >/dev/null 2>&1; then
            udevadm settle --timeout=2 >/dev/null 2>&1 || true
        fi
        for _ in 1 2 3 4 5; do
            scan_drm_nodes
            if (( ${#by_paths[@]} > 1 )); then
                break
            fi
            sleep 0.2
        done
    fi

    local selected=""
    local display_driver=""
    local preferred="${SELANDIA_PREFERRED_RENDER_BY_PATH:-}"
    local i

    # Identify active primary display GPU driver (works on both single-GPU and multi-GPU machines).
    for i in "${!by_paths[@]}"; do
        if (( discrete_flags[i] == 1 && connected_flags[i] == 1 )); then
            display_driver="${driver_names[$i]}"
            break
        fi
    done
    if [[ -z "${display_driver}" ]]; then
        for i in "${!by_paths[@]}"; do
            if (( connected_flags[i] == 1 )); then
                display_driver="${driver_names[$i]}"
                break
            fi
        done
    fi
    if [[ -z "${display_driver}" ]] && (( ${#driver_names[@]} > 0 )); then
        display_driver="${driver_names[0]}"
    fi

    if (( ${#by_paths[@]} > 1 )); then
        # 1. Discrete + connected (preferring SELANDIA_PREFERRED_RENDER_BY_PATH if matched)
        if [[ -n "${preferred}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( discrete_flags[i] == 1 && connected_flags[i] == 1 )) && [[ "${by_paths[$i]}" == "${preferred}" ]]; then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        if [[ -z "${selected}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( discrete_flags[i] == 1 && connected_flags[i] == 1 )); then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        # 2. Explicit preferred render node
        if [[ -z "${selected}" && -n "${preferred}" ]]; then
            for i in "${!by_paths[@]}"; do
                if [[ "${by_paths[$i]}" == "${preferred}" ]]; then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        # 3. Any connected GPU
        if [[ -z "${selected}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( connected_flags[i] == 1 )); then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        # 4. Any discrete GPU
        if [[ -z "${selected}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( discrete_flags[i] == 1 )); then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
    fi

    # Optional driver-scoped Intel `xe` VRR workaround (DRM Page flip busy / EBUSY).
    # Automatically omitted on AMD (`amdgpu`), NVIDIA (`nvidia`/`nouveau`), Intel `i915`, etc.
    # Can be explicitly opted out once upstream fixes xe VRR via SELANDIA_DISABLE_XE_VRR_QUIRK=1.
    local xe_quirk_block=""
    if [[ "${display_driver}" == "xe" && "${SELANDIA_DISABLE_XE_VRR_QUIRK:-0}" != "1" ]]; then
        xe_quirk_block=$'\n'"// 仅在检测到主显示显卡使用 Intel xe 驱动时注入：规避 DRM Page flip busy (EBUSY) 卡顿。
window-rule {
    match app-id=r#\"^(steam_app_0|steam_app_default)\$\"# title=\"^AzurPromilia\$\"
    match app-id=r#\"^azurpromilia\\.exe\$\"#
    match app-id=r#\"^NTEGame\\.exe\$\"#
    match app-id=r#\"^(cs2|gamescope)\$\"#
    match app-id=r#\"^skyrimse\\.exe\$\"# title=r#\"^Skyrim Special Edition\$\"#
    match app-id=r#\"^steam\$\"# title=r#\"^(Steam Big Picture Mode|Steam 大屏幕模式)\$\"#
    variable-refresh-rate false
}"
    fi

    local new_block
    if [[ -n "${selected}" && "${selected}" != *\"* && "${selected}" != *\\* ]]; then
        new_block="${BEGIN_MARKER}
// 自动守护主渲染节点（由 niri-render-guard 在会话启动前校验）；
// 更换显卡、PCIe 插槽或退回单显卡时会自动重选或解除锁定，避免 Niri 黑屏。
debug {
    render-drm-device \"${selected}\"
}${xe_quirk_block}
${END_MARKER}"
    else
        new_block="${BEGIN_MARKER}
// 单显卡或未检测到多卡环境：由 Niri 原生自动选择渲染节点。${xe_quirk_block}
${END_MARKER}"
    fi

    if "${dry_run}"; then
        printf '[dry-run] Discovered %d GPU render node(s); selected=%s; display_driver=%s\n' "${#by_paths[@]}" "${selected:-<auto>}" "${display_driver:-<unknown>}"
    fi

    local default_header
    default_header=$'// Selandia Niri · Auto-Managed GPU Render Guard & Driver Quirk Isolation\n// Responsibility: Holds the machine-local primary `render-drm-device` pin and driver-scoped VRR workarounds.\n// Isolation boundary: Managed exclusively by tools/niri-render-guard.sh; never touches conf/local.kdl or conf/custom-binds.kdl.'

    local updated=""
    if [[ "${original}" == *"${BEGIN_MARKER}"*"${END_MARKER}"* ]]; then
        local prefix="${original%%"${BEGIN_MARKER}"*}"
        local suffix="${original#*"${END_MARKER}"}"
        updated="${prefix}${new_block}${suffix}"
    else
        local trimmed="${original%"${original##*[![:space:]]}"}"
        if [[ -n "${trimmed}" ]]; then
            updated="${trimmed}"$'\n\n'"${new_block}"
        else
            updated="${default_header}"$'\n\n'"${new_block}"
        fi
    fi

    if "${target_exists}" && [[ "${updated}" == "${original}" ]]; then
        if "${dry_run}"; then
            printf '[dry-run] No changes needed in %s.\n' "${real_path}"
        fi
        strip_legacy_guard_from_sibling_local "${real_path}"
        return 0
    fi

    if "${dry_run}"; then
        if "${target_exists}"; then
            printf '[dry-run] Would update %s with:\n%s\n' "${real_path}" "${new_block}"
        else
            printf '[dry-run] Would initialize %s with:\n%s\n' "${real_path}" "${updated}"
        fi
        strip_legacy_guard_from_sibling_local "${real_path}"
        return 0
    fi

    local dir_path orig_mode
    dir_path="$(dirname -- "${real_path}")"
    orig_mode="$(LC_ALL=C stat -c '%a' -- "${real_path}" 2>/dev/null || printf '644')"
    guard_tmp_file="$(mktemp "${dir_path}/.render-guard.kdl.XXXXXX")" || return 0
    if printf '%s\n' "${updated}" > "${guard_tmp_file}" && chmod "${orig_mode}" -- "${guard_tmp_file}"; then
        mv -f -- "${guard_tmp_file}" "${real_path}" || rm -f -- "${guard_tmp_file}"
    else
        rm -f -- "${guard_tmp_file}"
    fi
    guard_tmp_file=""
    strip_legacy_guard_from_sibling_local "${real_path}"
    return 0
}

guard_main || printf 'niri-render-guard warning: non-fatal guard check skipped\n' >&2
exit 0
