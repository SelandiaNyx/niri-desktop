#!/usr/bin/env bash
# Hardware, distro, multilib, USB audio, firewall, and Snapper discovery helpers for `bootstrap.sh`.
#
# Responsibility:
#   - Read-only probing of distro metadata, CPU topology & microcode vendor, `[multilib]` status,
#     PCI GPU vendors/drivers (Intel/AMD/NVIDIA/VM), laptop battery/backlight/Bluetooth,
#     high-sample-rate (>= 96 kHz) USB audio DACs, firewall backend, and Snapper availability.
# Boundaries:
#   - Sourced library only; read-only probes never call `sudo` or modify system files.
# shellcheck disable=SC2034,SC2154

HOST_ARCH="$(uname -m)"
HOST_KERNEL="$(uname -r)"
DISTRO_NAME="Arch Linux"
DISTRO_ID="arch"
HAS_PACMAN=false
command -v pacman >/dev/null 2>&1 && HAS_PACMAN=true

detect_distro_info() {
    if [[ -r /etc/os-release ]]; then
        local pretty="" os_id=""
        pretty="$(LC_ALL=C awk -F= '/^PRETTY_NAME=/{v=$2; gsub(/^"|"$/,"",v); print v; exit}' /etc/os-release)"
        os_id="$(LC_ALL=C awk -F= '/^ID=/{v=$2; gsub(/^"|"$/,"",v); print v; exit}' /etc/os-release)"
        [[ -n "${pretty}" ]] && DISTRO_NAME="${pretty}"
        [[ -n "${os_id}" ]] && DISTRO_ID="${os_id}"
    fi
    if [[ "${HOST_ARCH}" != "x86_64" ]]; then
        if "${dry_run}"; then
            printf '[warn] Expected x86_64 architecture, detected %s.\n' "${HOST_ARCH}" >&2
        else
            fail "Unsupported architecture ${HOST_ARCH}; NiriDesk targets x86_64 Arch Linux."
        fi
    fi
    if ! "${HAS_PACMAN}" && ! "${dry_run}" && ! "${skip_packages}"; then
        fail "pacman not found; this bootstrap installer targets Arch Linux and Arch-based distributions."
    fi
}

CPU_VENDOR="unknown"
CPU_MODEL="unknown"
CPU_CORES="1"
CPU_TOPOLOGY="homogeneous"
CPU_UCODE_PKG=""

detect_cpu_info() {
    if [[ -r /proc/cpuinfo ]]; then
        CPU_VENDOR="$(LC_ALL=C awk -F: '/^vendor_id[[:space:]]*:/{gsub(/^[[:space:]]+|[[:space:]]+$/,"",$2); print $2; exit}' /proc/cpuinfo)"
        CPU_MODEL="$(LC_ALL=C awk -F: '/^model name[[:space:]]*:/{gsub(/^[[:space:]]+|[[:space:]]+$/,"",$2); print $2; exit}' /proc/cpuinfo)"
    fi
    if command -v nproc >/dev/null 2>&1; then
        CPU_CORES="$(nproc 2>/dev/null || printf '1')"
    fi
    if [[ -d /sys/devices/cpu_core && -d /sys/devices/cpu_atom ]]; then
        CPU_TOPOLOGY="hybrid (P/E-core)"
    fi
    case "${CPU_VENDOR}" in
        GenuineIntel) CPU_UCODE_PKG="intel-ucode" ;;
        AuthenticAMD) CPU_UCODE_PKG="amd-ucode" ;;
        *) CPU_UCODE_PKG="" ;;
    esac
}

MULTILIB_CURRENTLY_ENABLED=false
EFFECTIVE_MULTILIB=false

is_multilib_enabled_in_conf() {
    local conf_path="$1"
    [[ -r "${conf_path}" ]] || return 1
    LC_ALL=C awk '
        BEGIN { in_multilib = 0; active = 0 }
        {
            line = $0
            sub(/#.*/, "", line)
            gsub(/^[[:space:]]+|[[:space:]]+$/, "", line)
            if (line == "") next
            if (line ~ /^\[.*\]$/) {
                in_multilib = (tolower(line) == "[multilib]")
                next
            }
            if (in_multilib && (line ~ /^Include[[:space:]]*=/ || line ~ /^Server[[:space:]]*=/)) {
                active = 1
            }
        }
        END { exit(active ? 0 : 1) }
    ' "${conf_path}"
}

detect_multilib_state() {
    if is_multilib_enabled_in_conf /etc/pacman.conf; then
        MULTILIB_CURRENTLY_ENABLED=true
    else
        MULTILIB_CURRENTLY_ENABLED=false
    fi

    if "${MULTILIB_CURRENTLY_ENABLED}" || [[ "${profile}" == "gaming" ]]; then
        EFFECTIVE_MULTILIB=true
    else
        EFFECTIVE_MULTILIB=false
    fi
}

GPU_DISCOVERED_SUMMARY=()
HW_GPU_PACKAGES=()

append_unique_to_array() {
    local arr_name="$1"
    shift
    local -n target_arr="${arr_name}"
    local item existing found
    for item in "$@"; do
        [[ -n "${item}" ]] || continue
        found=false
        for existing in "${target_arr[@]+"${target_arr[@]}"}"; do
            if [[ "${existing}" == "${item}" ]]; then
                found=true
                break
            fi
        done
        if ! "${found}"; then
            target_arr+=("${item}")
        fi
    done
}

detect_gpu_info() {
    GPU_DISCOVERED_SUMMARY=()
    HW_GPU_PACKAGES=()
    local matched_known=false
    local dev slot pci_class vendor drv_link drv_name vendor_label

    if [[ -d /sys/bus/pci/devices ]]; then
        for dev in /sys/bus/pci/devices/*; do
            [[ -d "${dev}" ]] || continue
            pci_class="$(read_first_line "${dev}/class")"
            [[ "${pci_class}" == 0x03* ]] || continue

            slot="${dev##*/}"
            vendor="$(read_first_line "${dev}/vendor")"
            vendor="${vendor,,}"
            drv_name="unbound"
            if [[ -L "${dev}/driver" ]]; then
                drv_link="$(readlink -f -- "${dev}/driver" 2>/dev/null || true)"
                [[ -n "${drv_link}" ]] && drv_name="${drv_link##*/}"
            fi

            case "${vendor}" in
                0x8086)
                    vendor_label="Intel"
                    matched_known=true
                    append_unique_to_array HW_GPU_PACKAGES mesa vulkan-intel intel-media-driver
                    if "${EFFECTIVE_MULTILIB}"; then
                        append_unique_to_array HW_GPU_PACKAGES lib32-mesa lib32-vulkan-intel
                    fi
                    ;;
                0x1002)
                    vendor_label="AMD"
                    matched_known=true
                    # `mesa` provides and replaces `libva-mesa-driver` on modern Arch Linux.
                    append_unique_to_array HW_GPU_PACKAGES mesa vulkan-radeon
                    if "${EFFECTIVE_MULTILIB}"; then
                        append_unique_to_array HW_GPU_PACKAGES lib32-mesa lib32-vulkan-radeon
                    fi
                    ;;
                0x10de)
                    vendor_label="NVIDIA"
                    matched_known=true
                    local has_dkms_headers=false is_std_linux=false has_alt_kernel=false
                    if [[ -e "/usr/lib/modules/${HOST_KERNEL}/build/Makefile" ]] \
                        || { "${HAS_PACMAN}" && pacman -Qsq '^linux.*-headers$' >/dev/null 2>&1; }; then
                        has_dkms_headers=true
                    fi
                    if [[ "${HOST_KERNEL}" == *-arch* ]]; then
                        is_std_linux=true
                    fi
                    if "${HAS_PACMAN}"; then
                        local alt_k
                        for alt_k in linux-zen linux-lts linux-hardened linux-rt linux-rt-lts linux-cachyos; do
                            if pacman -Q -- "${alt_k}" >/dev/null 2>&1; then
                                has_alt_kernel=true
                                break
                            fi
                        done
                    fi

                    # Use prebuilt `nvidia-open` only when running standard Arch `linux` without DKMS headers or secondary kernels;
                    # otherwise pick `nvidia-open-dkms` and pull missing headers for installed official kernels so DKMS succeeds.
                    if "${is_std_linux}" && ! "${has_dkms_headers}" && ! "${has_alt_kernel}"; then
                        append_unique_to_array HW_GPU_PACKAGES nvidia-open
                    else
                        append_unique_to_array HW_GPU_PACKAGES nvidia-open-dkms
                        if "${HAS_PACMAN}"; then
                            local kern_pkg
                            for kern_pkg in linux linux-zen linux-lts linux-hardened linux-rt linux-rt-lts linux-cachyos; do
                                if pacman -Q -- "${kern_pkg}" >/dev/null 2>&1 \
                                    && ! pacman -Q -- "${kern_pkg}-headers" >/dev/null 2>&1; then
                                    append_unique_to_array HW_GPU_PACKAGES "${kern_pkg}-headers"
                                fi
                            done
                        fi
                    fi
                    append_unique_to_array HW_GPU_PACKAGES nvidia-utils
                    if "${EFFECTIVE_MULTILIB}"; then
                        append_unique_to_array HW_GPU_PACKAGES lib32-nvidia-utils
                    fi
                    ;;
                *)
                    vendor_label="Generic/VM (${vendor:-unknown})"
                    ;;
            esac

            GPU_DISCOVERED_SUMMARY+=("${slot} [${vendor_label}] class=${pci_class} driver=${drv_name}")
        done
    fi

    if ! "${matched_known}"; then
        append_unique_to_array HW_GPU_PACKAGES mesa
        if (( ${#GPU_DISCOVERED_SUMMARY[@]} == 0 )); then
            GPU_DISCOVERED_SUMMARY+=("none detected (VM/headless fallback -> mesa)")
        fi
    fi
}

IS_LAPTOP_OR_BACKLIGHT=false
HAS_BATTERY=false
HAS_BACKLIGHT=false
HAS_BLUETOOTH=false
HW_PERIPHERAL_PACKAGES=()

# Parallel arrays describing forced >= 96 kHz USB playback devices discovered from ALSA stream0.
HIGH_RATE_USB_LONGNAMES=()
HIGH_RATE_USB_MIN_RATES=()
HIGH_RATE_USB_MAX_RATES=()
HIGH_RATE_USB_HEADROOMS=()
HIGH_RATE_USB_PERIODS=()
MULTIRATE_USB_NOTES=()

compute_usb_audio_guard_params() {
    local rate="$1"
    if (( rate < 96000 )); then
        printf '0|0'
    elif (( rate <= 176400 )); then
        printf '1024|512'
    elif (( rate <= 256000 )); then
        printf '2048|1024'
    else
        printf '4096|2048'
    fi
}

detect_peripherals_and_audio() {
    IS_LAPTOP_OR_BACKLIGHT=false
    HAS_BATTERY=false
    HAS_BACKLIGHT=false
    HAS_BLUETOOTH=false
    HW_PERIPHERAL_PACKAGES=()
    HIGH_RATE_USB_LONGNAMES=()
    HIGH_RATE_USB_MIN_RATES=()
    HIGH_RATE_USB_MAX_RATES=()
    HIGH_RATE_USB_HEADROOMS=()
    HIGH_RATE_USB_PERIODS=()
    MULTIRATE_USB_NOTES=()

    local entry
    for entry in /sys/class/power_supply/BAT*; do
        if [[ -e "${entry}" ]]; then
            HAS_BATTERY=true
            break
        fi
    done
    for entry in /sys/class/backlight/*; do
        if [[ -e "${entry}" ]]; then
            HAS_BACKLIGHT=true
            break
        fi
    done
    if "${HAS_BATTERY}" || "${HAS_BACKLIGHT}"; then
        IS_LAPTOP_OR_BACKLIGHT=true
        append_unique_to_array HW_PERIPHERAL_PACKAGES power-profiles-daemon brightnessctl
    fi

    # Detect Bluetooth radios without requiring usbutils to be preinstalled:
    # 1) Active HCI interface in sysfs, 2) USB Wireless/RF/Bluetooth class (e0/01/01), 3) lsusb fallback.
    for entry in /sys/class/bluetooth/*; do
        if [[ -e "${entry}" ]]; then
            HAS_BLUETOOTH=true
            break
        fi
    done
    if ! "${HAS_BLUETOOTH}" && [[ -d /sys/bus/usb/devices ]]; then
        local udev uclass usub uproto
        for udev in /sys/bus/usb/devices/*; do
            [[ -r "${udev}/bDeviceClass" ]] || continue
            uclass="$(read_first_line "${udev}/bDeviceClass")"
            usub="$(read_first_line "${udev}/bDeviceSubClass")"
            uproto="$(read_first_line "${udev}/bDeviceProtocol")"
            if [[ "${uclass,,}" == "e0" && "${usub,,}" == "01" && "${uproto,,}" == "01" ]]; then
                HAS_BLUETOOTH=true
                break
            fi
        done
    fi
    if ! "${HAS_BLUETOOTH}" && command -v lsusb >/dev/null 2>&1; then
        local lsusb_out
        lsusb_out="$(lsusb 2>/dev/null || true)"
        if grep -qiE 'bluetooth' <<< "${lsusb_out}"; then
            HAS_BLUETOOTH=true
        fi
    fi

    # Probe ALSA USB audio playback rate bounds from /proc/asound/card*/stream0.
    local stream_file parsed longname min_rate max_rate guard_pair headroom period
    for stream_file in /proc/asound/card*/stream0; do
        [[ -r "${stream_file}" ]] || continue
        parsed="$(LC_ALL=C awk '
            NR == 1 {
                longname = $0
                sub(/[[:space:]]*:[[:space:]]*USB Audio[[:space:]]*$/, "", longname)
                gsub(/^[[:space:]]+|[[:space:]]+$/, "", longname)
                next
            }
            /^Playback:/ { in_pb = 1; next }
            /^Capture:/  { in_pb = 0; next }
            in_pb && /^[[:space:]]*Rates:/ {
                line = $0
                sub(/^[[:space:]]*Rates:[[:space:]]*/, "", line)
                n = split(line, tok, /[^0-9]+/)
                for (i = 1; i <= n; i++) {
                    if (tok[i] ~ /^[0-9]+$/ && (tok[i] + 0) >= 8000) {
                        r = tok[i] + 0
                        if (min_r == 0 || r < min_r) min_r = r
                        if (r > max_r) max_r = r
                    }
                }
            }
            END {
                if (longname != "" && min_r > 0) {
                    printf "%s\t%d\t%d\n", longname, min_r, max_r
                }
            }
        ' "${stream_file}" 2>/dev/null || true)"
        [[ -n "${parsed}" ]] || continue
        IFS=$'\t' read -r longname min_rate max_rate <<< "${parsed}"
        if [[ "${min_rate}" =~ ^[0-9]+$ ]] && (( min_rate >= 96000 )); then
            guard_pair="$(compute_usb_audio_guard_params "${min_rate}")"
            headroom="${guard_pair%%|*}"
            period="${guard_pair##*|}"
            HIGH_RATE_USB_LONGNAMES+=("${longname}")
            HIGH_RATE_USB_MIN_RATES+=("${min_rate}")
            HIGH_RATE_USB_MAX_RATES+=("${max_rate}")
            HIGH_RATE_USB_HEADROOMS+=("${headroom}")
            HIGH_RATE_USB_PERIODS+=("${period}")
        elif [[ "${max_rate}" =~ ^[0-9]+$ ]] && (( max_rate >= 96000 )); then
            MULTIRATE_USB_NOTES+=("${longname} (${min_rate}..${max_rate} Hz)")
        fi
    done
}

# ------------------------------------------------------------------------------
# Section 2 · Package Manifest & Suite Resolution (Single Source in packages.txt)
# ------------------------------------------------------------------------------

FIREWALL_STATUS="none"

detect_firewall_state() {
    FIREWALL_STATUS="none"
    local fw_active=false ufw_active=false ufw_conf_enabled=false
    if command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
        if run_with_timeout 3 systemctl is-active --quiet firewalld.service 2>/dev/null \
            || run_with_timeout 3 systemctl is-enabled --quiet firewalld.service 2>/dev/null; then
            fw_active=true
        fi
        if run_with_timeout 3 systemctl is-active --quiet ufw.service 2>/dev/null; then
            ufw_active=true
        fi
    fi
    if [[ -r /etc/ufw/ufw.conf ]] && grep -qE '^[[:space:]]*ENABLED=yes([[:space:]]|$)' /etc/ufw/ufw.conf 2>/dev/null; then
        ufw_conf_enabled=true
    fi

    if "${fw_active}"; then
        FIREWALL_STATUS="firewalld"
    elif "${ufw_active}" && "${ufw_conf_enabled}"; then
        FIREWALL_STATUS="ufw"
    else
        FIREWALL_STATUS="inactive"
    fi
}

SNAPPER_PRESENT=false
detect_snapper_state() {
    SNAPPER_PRESENT=false
    if command -v snapper >/dev/null 2>&1 || { "${HAS_PACMAN}" && pacman -Q -- snapper >/dev/null 2>&1; }; then
        SNAPPER_PRESENT=true
    fi
}

