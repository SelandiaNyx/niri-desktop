#!/usr/bin/env bash
# NiriDesk Spatial Architecture · Zero-to-Desktop Arch Linux Bootstrap Installer
#
# Responsibility:
#   - Provides a one-command guided & automated zero-to-desktop installer starting from a
#     minimal x86_64 Arch Linux (or Arch-based distro: EndeavourOS, CachyOS, Garuda, Manjaro) TTY.
#   - Dynamically probes CPU microcode vendor, PCI display controllers (Intel/AMD/NVIDIA/VM),
#     laptop battery/backlight, Bluetooth radios, high-sample-rate (>= 96 kHz) USB audio DACs,
#     and existing [multilib] / firewall / display-manager state without any hardware hardcoding.
#   - Syncs official Arch packages safely via `pacman -Syu --needed` (never `pacman -Sy <pkg>`),
#     builds & deploys all 9 Rust binaries + user configs via `./control.sh install --no-packages`,
#     configures PipeWire/WirePlumber audio XRUN headroom & XDG dirs, and applies system templates
#     (`/usr/local/bin/niridesk-greeter`, `greetd`, `udev`, `tmpfiles`, `zram`, `sysctl`, `snapper`)
#     plus essential system services.
#
# Managed Targets:
#   - Optional `/etc/pacman.conf` (`[multilib]` enabled with timestamped backup on `gaming` profile)
#   - `/usr/local/bin/niridesk-greeter` (0755)
#   - `/etc/greetd/config.toml` & `/etc/greetd/niri-greeter.kdl` (0644, unless `--no-greeter`)
#   - `/etc/udev/rules.d/65-niridesk-rgb.rules` (0644) + `udevadm` reload
#   - `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf` (0644) + `systemd-tmpfiles --create`
#   - `/etc/systemd/zram-generator.conf.d/50-niridesk.conf` (0644, created ONLY if absent and no legacy `/etc/systemd/zram-generator.conf` exists)
#   - `/etc/sysctl.d/99-niridesk-studio.conf` (0644, created ONLY if absent)
#   - `/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf` (0644, ONLY if `snapper` installed)
#   - `${XDG_CONFIG_HOME:-~/.config}/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf`
#   - `${XDG_CONFIG_HOME:-~/.config}/wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf` (if >=96kHz USB sink detected and absent)
#
# Boundaries & Safety Invariants:
#   - Never runs as raw root (`EUID == 0`) in live mode so Cargo artifacts & XDG dotfiles stay user-owned.
#   - Never executes `sudo` or mutates files/services when `--dry-run` is passed.
#   - Never performs Arch partial upgrades (`pacman -Sy <pkg>`).
#   - Never overwrites user-customized `/etc/systemd/zram-generator.conf(.d/50-niridesk.conf)` or `/etc/sysctl.d/99-niridesk-studio.conf`.
#   - Never stops an active graphical display manager mid-session (`greetd` uses `enable` without `--now`).
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
config_home="${XDG_CONFIG_HOME:-$HOME/.config}"
state_home="${XDG_STATE_HOME:-$HOME/.local/state}"
bin_home="${XDG_BIN_HOME:-$HOME/.local/bin}"
state_dir="${state_home}/niridesk"

# Temporary files created during rendering are cleaned up on exit/interrupt.
BOOTSTRAP_TMP_FILES=()
cleanup_bootstrap_temps() {
    local f
    for f in "${BOOTSTRAP_TMP_FILES[@]+"${BOOTSTRAP_TMP_FILES[@]}"}"; do
        if [[ -n "${f}" && -e "${f}" ]]; then
            rm -f -- "${f}" 2>/dev/null || true
        fi
    done
}
trap cleanup_bootstrap_temps EXIT INT TERM

make_temp_file() {
    local prefix="$1"
    local tmp
    tmp="$(mktemp "/tmp/${prefix}.XXXXXX")"
    BOOTSTRAP_TMP_FILES+=("${tmp}")
    printf '%s' "${tmp}"
}

detect_ui_language() {
    local lang="${LC_ALL:-${LC_MESSAGES:-${LANG:-en_US}}}"
    local lang_file="${state_dir}/language.json"
    if [[ -f "${lang_file}" && -r "${lang_file}" && ! -L "${lang_file}" ]]; then
        local raw
        raw="$(<"${lang_file}")"
        if [[ "${raw}" =~ \"ui_language\"[[:space:]]*:[[:space:]]*\"(zh_CN|en_US)\" ]]; then
            lang="${BASH_REMATCH[1]}"
        fi
    fi
    case "${lang}" in
        zh*|ZH*) printf 'zh_CN' ;;
        *) printf 'en_US' ;;
    esac
}

ui_lang="$(detect_ui_language)"
msg_tr() {
    if [[ "${ui_lang}" == "zh_CN" ]]; then
        printf '%s' "$2"
    else
        printf '%s' "$1"
    fi
}

fail() {
    printf 'Error: %s\n' "$*" >&2
    exit 1
}

read_first_line() {
    local path="$1"
    local line=""
    if [[ -r "${path}" ]]; then
        IFS= read -r line < "${path}" || true
    fi
    printf '%s' "${line}"
}

run_with_timeout() {
    local secs="$1"
    shift
    if command -v timeout >/dev/null 2>&1; then
        timeout --kill-after=2s "${secs}s" "$@"
    else
        "$@"
    fi
}

usage() {
    if [[ "${ui_lang}" == "zh_CN" ]]; then
        cat <<'HELP'
NiriDesk · x86_64 Arch Linux 零基础一键桌面引导安装器 (Zero-to-Desktop)

用法:
  ./bootstrap.sh [选项]
  ./control.sh bootstrap [选项]

选项:
  --profile <suite>   选择安装方案: minimal | desktop (默认) | gaming | creator
                        - minimal: 仅 Niri + NiriDesk Studio + 核心驱动与系统服务
                        - desktop: 完整日常桌面（核心 + Firefox/Nautilus/Zed/Neovim/Yazi 等）
                        - gaming:  游戏全能版（完整桌面 + 自动启用 [multilib] + Steam/Lutris/MangoHud/GameMode/scx/Wine）
                        - creator: 创作办公版（完整桌面 + OBS Studio / GIMP / LibreOffice）
  --yes               非交互模式，自动确认所有提示（pacman 自动使用 --noconfirm）
  --dry-run           仅打印完整硬件探测结果、软件清单、配置与服务变更计划，不执行任何写入或 sudo
  --no-greeter        跳过 /etc/greetd 配置写入与 greetd.service 启用（保留现有登录器或 TTY）
  --no-reboot         安装完成后不询问重启
  --no-packages       跳过 pacman 软件包同步与安装（仅构建 Rust 与部署配置/服务）
  --offline           向 Cargo 构建传递 --offline 参数
  -h, --help          显示本帮助信息
HELP
    else
        cat <<'HELP'
NiriDesk · Zero-to-Desktop x86_64 Arch Linux Bootstrap Installer

Usage:
  ./bootstrap.sh [OPTIONS]
  ./control.sh bootstrap [OPTIONS]

Options:
  --profile <suite>   Select suite: minimal | desktop (default) | gaming | creator
                        - minimal: Niri + NiriDesk Studio + hardware drivers & system services only
                        - desktop: Full everyday desktop (Core + Firefox/Nautilus/Zed/Neovim/Yazi/etc.)
                        - gaming:  Gaming all-rounder (Desktop + auto [multilib] + Steam/Lutris/MangoHud/GameMode/scx/Wine)
                        - creator: Creator & office (Desktop + OBS Studio / GIMP / LibreOffice)
  --yes               Non-interactive mode; skip confirmation prompts (passes --noconfirm to pacman)
  --dry-run           Print planned hardware detections, packages, configs & services without modifying anything or running sudo
  --no-greeter        Skip /etc/greetd templates and greetd.service activation
  --no-reboot         Skip end-of-install reboot prompt
  --no-packages       Skip pacman package installation step
  --offline           Pass --offline to cargo build via control.sh
  -h, --help          Show this help
HELP
    fi
}

profile="desktop"
profile_explicit=false
confirmed=false
dry_run=false
no_greeter=false
no_reboot=false
skip_packages=false
offline_mode=false

validate_profile() {
    case "$1" in
        minimal|desktop|gaming|creator) ;;
        *)
            printf 'Error: invalid profile "%s" (expected minimal, desktop, gaming, or creator).\n' "$1" >&2
            exit 2
            ;;
    esac
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --profile)
            if [[ $# -lt 2 ]]; then
                printf 'Error: missing value after --profile\n' >&2
                exit 2
            fi
            validate_profile "$2"
            profile="$2"
            profile_explicit=true
            shift 2
            ;;
        --profile=*)
            val="${1#--profile=}"
            validate_profile "${val}"
            profile="${val}"
            profile_explicit=true
            shift
            ;;
        --yes|-y)
            confirmed=true
            shift
            ;;
        --dry-run)
            dry_run=true
            shift
            ;;
        --no-greeter)
            no_greeter=true
            shift
            ;;
        --no-reboot)
            no_reboot=true
            shift
            ;;
        --no-packages)
            skip_packages=true
            shift
            ;;
        --offline)
            offline_mode=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'Error: unknown option: %s\n' "$1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

choose_profile_interactive() {
    local choice
    printf '\n'
    printf '========================================================================\n'
    printf '  NiriDesk · Arch Linux 零基础一键桌面引导安装器 (Zero-to-Desktop)\n'
    printf '  Automated Hardware Drivers · Niri Desktop · NiriDesk Studio · IME\n'
    printf '========================================================================\n'
    printf '\n'
    printf '请选择最适合您的安装方案 / Choose your desktop suite:\n\n'
    printf '  1. 完整日常桌面 [推荐] · Full Everyday Desktop [Recommended]\n'
    printf '     Niri + NiriDesk Studio + 浏览器/文件管理/看图/PDF/终端/Zed/Neovim/中文输入法\n\n'
    printf '  2. 游戏全能版 [桌面 + Steam/Lutris/MangoHud/GameMode/scx] · Gaming Suite\n'
    printf '     完整桌面 + 自动开启 [multilib] 32位库 + Steam/Lutris/Wine-Staging/录屏\n\n'
    printf '  3. 创作办公版 [桌面 + OBS/GIMP/LibreOffice] · Creator & Office Suite\n'
    printf '     完整桌面 + OBS 直播录屏 / GIMP 修图 / LibreOffice 办公套件\n\n'
    printf '  4. 极简桌面核心 [仅 Niri + Studio] · Minimal Core\n'
    printf '     仅安装核心桌面合成器、Studio 控制中心、显卡驱动、输入法与底层系统护航\n\n'
    printf '  0. 退出安装 / Exit\n\n'

    while true; do
        if ! read -r -p '请输入序号 [默认 1] / Enter choice [1]: ' choice; then
            exit 0
        fi
        case "${choice}" in
            ""|1) profile="desktop"; return 0 ;;
            2) profile="gaming"; return 0 ;;
            3) profile="creator"; return 0 ;;
            4) profile="minimal"; return 0 ;;
            0|q|Q) printf '%s\n' "$(msg_tr 'Cancelled.' '已取消安装。')"; exit 0 ;;
            *) printf '%s\n' "$(msg_tr 'Please enter 1, 2, 3, 4, or 0.' '请输入 1、2、3、4 或 0。')" ;;
        esac
    done
}

# (Interactive suite picker is invoked inside Main Flow only when executed directly.)

# ------------------------------------------------------------------------------
# Section 1 · Universal Hardware & Host Probing (Read-Only, Zero Hardcoding)
# ------------------------------------------------------------------------------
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
CORE_BASE_PACKAGES=()
SUITE_CORE_EXTRAS=()
SUITE_GUI_PACKAGES=()
SUITE_GAMING_PACKAGES=()
SUITE_CREATOR_PACKAGES=()
ALL_PLANNED_PACKAGES=()
PACKAGES_TO_INSTALL=()
PACKAGES_SKIPPED_NOTES=()

load_packages_manifest() {
    local manifest="${root}/packages.txt"
    [[ -f "${manifest}" ]] || fail "Missing ${manifest}"

    CORE_BASE_PACKAGES=()
    SUITE_CORE_EXTRAS=()
    SUITE_GUI_PACKAGES=()
    SUITE_GAMING_PACKAGES=()
    SUITE_CREATOR_PACKAGES=()

    local line bare grp pkg
    while IFS= read -r line || [[ -n "${line}" ]]; do
        if [[ "${line}" =~ ^[[:space:]]*#[[:space:]]*bootstrap[[:space:]]+(core|gui|gaming|creator)[[:space:]]+([a-zA-Z0-9_+][a-zA-Z0-9@._+-]*)([[:space:]]|$) ]]; then
            grp="${BASH_REMATCH[1]}"
            pkg="${BASH_REMATCH[2]}"
            case "${grp}" in
                core) append_unique_to_array SUITE_CORE_EXTRAS "${pkg}" ;;
                gui) append_unique_to_array SUITE_GUI_PACKAGES "${pkg}" ;;
                gaming) append_unique_to_array SUITE_GAMING_PACKAGES "${pkg}" ;;
                creator) append_unique_to_array SUITE_CREATOR_PACKAGES "${pkg}" ;;
            esac
            continue
        fi

        bare="${line%%#*}"
        bare="${bare//[[:space:]]/}"
        [[ -n "${bare}" ]] || continue
        [[ "${bare}" =~ ^[a-zA-Z0-9_+][a-zA-Z0-9@._+-]*$ ]] || fail "Invalid package entry in packages.txt: ${bare}"
        append_unique_to_array CORE_BASE_PACKAGES "${bare}"
    done < "${manifest}"

    # Defensive fallback defaults if suite comments were ever trimmed externally.
    (( ${#SUITE_CORE_EXTRAS[@]} > 0 )) || SUITE_CORE_EXTRAS=(
        greetd zram-generator ufw power-profiles-daemon upower pacman-contrib
        lm_sensors tesseract-data-chi_sim bluez-utils fish base-devel git
    )
    (( ${#SUITE_GUI_PACKAGES[@]} > 0 )) || SUITE_GUI_PACKAGES=(
        firefox nautilus loupe evince file-roller btop nvtop zed neovim yazi ffmpeg
    )
    (( ${#SUITE_GAMING_PACKAGES[@]} > 0 )) || SUITE_GAMING_PACKAGES=(
        steam lutris mangohud lib32-mangohud gamemode lib32-gamemode scx-scheds wine-staging gpu-screen-recorder
    )
    (( ${#SUITE_CREATOR_PACKAGES[@]} > 0 )) || SUITE_CREATOR_PACKAGES=(
        obs-studio gimp libreoffice-fresh
    )
}

build_package_plan() {
    load_packages_manifest
    ALL_PLANNED_PACKAGES=()
    PACKAGES_TO_INSTALL=()
    PACKAGES_SKIPPED_NOTES=()

    append_unique_to_array ALL_PLANNED_PACKAGES "${CORE_BASE_PACKAGES[@]}"
    append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_CORE_EXTRAS[@]}"
    if [[ -n "${CPU_UCODE_PKG}" ]]; then
        append_unique_to_array ALL_PLANNED_PACKAGES "${CPU_UCODE_PKG}"
    fi
    append_unique_to_array ALL_PLANNED_PACKAGES "${HW_GPU_PACKAGES[@]+"${HW_GPU_PACKAGES[@]}"}"
    append_unique_to_array ALL_PLANNED_PACKAGES "${HW_PERIPHERAL_PACKAGES[@]+"${HW_PERIPHERAL_PACKAGES[@]}"}"

    case "${profile}" in
        minimal)
            ;;
        desktop)
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_GUI_PACKAGES[@]}"
            ;;
        gaming)
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_GUI_PACKAGES[@]}"
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_GAMING_PACKAGES[@]}"
            ;;
        creator)
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_GUI_PACKAGES[@]}"
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_CREATOR_PACKAGES[@]}"
            ;;
    esac

    local pkg
    for pkg in "${ALL_PLANNED_PACKAGES[@]}"; do
        if "${HAS_PACMAN}"; then
            # Handle alternative PPD providers (`tuned-ppd`, `tlp-pd`) & `wine` vs `wine-staging` gracefully
            # so Arch derivatives never abort under `--noconfirm`.
            if [[ "${pkg}" == "power-profiles-daemon" ]] && { pacman -Q -- tuned-ppd >/dev/null 2>&1 || pacman -Q -- tlp-pd >/dev/null 2>&1; }; then
                PACKAGES_SKIPPED_NOTES+=("power-profiles-daemon (already provided by installed tuned-ppd/tlp-pd)")
                continue
            fi
            if "${confirmed}" && [[ "${pkg}" == "wine-staging" ]] \
                && pacman -Q -- wine >/dev/null 2>&1 && ! pacman -Q -- wine-staging >/dev/null 2>&1; then
                PACKAGES_SKIPPED_NOTES+=("wine-staging (regular wine already installed; kept to avoid non-interactive conflict)")
                continue
            fi
            if ! pacman -Q -- "${pkg}" >/dev/null 2>&1; then
                PACKAGES_TO_INSTALL+=("${pkg}")
            fi
        else
            PACKAGES_TO_INSTALL+=("${pkg}")
        fi
    done
}

# ------------------------------------------------------------------------------
# Section 3 · System Inspection Helpers (Firewall, Services, Templates, Audio)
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

render_zram_conf() {
    cat <<'EOF'
# Managed by NiriDesk · Compressed ZRAM Swap
[zram0]
zram-size = min(ram / 2, 16384)
compression-algorithm = zstd
EOF
}

render_sysctl_studio_conf() {
    cat <<'EOF'
# Managed by NiriDesk Studio · Virtual Memory & Gaming Mapping Tunables
vm.swappiness = 60
vm.max_map_count = 1048576
vm.vfs_cache_pressure = 50
EOF
}

render_pipewire_pulse_wine_conf() {
    cat <<'EOF'
# Managed by NiriDesk Studio — Universal Wine/Proton/Game PipeWire-Pulse Buffer Floor
# Prevents PulseAudio clients (e.g. Wine/Wwise) from requesting fragile 128/256 quanta
# under heavy GPU/shader compilation load while keeping latency at ~10.67 ms.
pulse.properties = {
  pulse.min.req     = 512/48000
  pulse.min.quantum = 512/48000
}
EOF
}

escape_spa_json_str() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    printf '%s' "${s}"
}

render_wireplumber_usb_guard_conf() {
    local idx escaped_name
    printf '# Managed by NiriDesk Bootstrap — Universal High-Rate USB Audio Headroom Guard\n'
    printf '# Scales ALSA headroom proportionally for >= 96 kHz USB sinks (~10.67 ms cushion)\n'
    printf '# while leaving standard 48 kHz USB headsets untouched at native low latency.\n'
    printf 'monitor.alsa.rules = [\n'
    for idx in "${!HIGH_RATE_USB_LONGNAMES[@]}"; do
        escaped_name="$(escape_spa_json_str "${HIGH_RATE_USB_LONGNAMES[$idx]}")"
        printf '  {\n'
        printf '    matches = [\n'
        printf '      {\n'
        printf '        media.class = "Audio/Sink"\n'
        printf '        device.bus = "usb"\n'
        printf '        alsa.long_card_name = "%s"\n' "${escaped_name}"
        printf '      }\n'
        printf '    ]\n'
        printf '    actions = {\n'
        printf '      update-props = {\n'
        printf '        api.alsa.period-size = %s\n' "${HIGH_RATE_USB_PERIODS[$idx]}"
        printf '        api.alsa.headroom = %s\n' "${HIGH_RATE_USB_HEADROOMS[$idx]}"
        printf '      }\n'
        printf '    }\n'
        if (( idx + 1 < ${#HIGH_RATE_USB_LONGNAMES[@]} )); then
            printf '  },\n'
        else
            printf '  }\n'
        fi
    done
    printf ']\n'
}

render_fcitx5_starter_profile() {
    local im_id="$1"
    printf '[Groups/0]\n'
    printf 'Name=Default\n'
    printf 'Default Layout=us\n'
    printf 'DefaultIM=%s\n' "${im_id}"
    printf '\n'
    printf '[Groups/0/Items/0]\n'
    printf 'Name=keyboard-us\n'
    if [[ -n "${im_id}" && "${im_id}" != "keyboard-us" ]]; then
        printf '\n'
        printf '[Groups/0/Items/1]\n'
        printf 'Name=%s\n' "${im_id}"
    fi
    printf '\n'
    printf '[GroupOrder]\n'
    printf '0=Default\n'
}

pick_fcitx5_starter_im() {
    if [[ -r /usr/share/fcitx5/inputmethod/pinyin.conf ]]; then
        printf 'pinyin'
    elif [[ -r /usr/share/fcitx5/inputmethod/rime.conf ]]; then
        printf 'rime'
    else
        printf 'keyboard-us'
    fi
}

atomic_write_user_file() {
    local dest="$1"
    local content="$2"
    local parent tmp_file
    parent="$(dirname -- "${dest}")"
    mkdir -p -- "${parent}"
    if [[ -L "${dest}" ]]; then
        rm -f -- "${dest}"
    fi
    tmp_file="$(mktemp "${parent}/.tmp-niridesk.XXXXXX")"
    printf '%s\n' "${content}" > "${tmp_file}"
    chmod 0644 -- "${tmp_file}"
    mv -f -- "${tmp_file}" "${dest}"
}

# ------------------------------------------------------------------------------
# Section 4 · Execution Plan Summary (Used for Both --dry-run and Pre-Install)
# ------------------------------------------------------------------------------
print_bootstrap_plan() {
    local prefix=""
    if "${dry_run}"; then
        prefix="[dry-run] "
    fi

    printf '\n'
    printf '%s==> %s\n' "${prefix}" "$(msg_tr 'NiriDesk · Zero-to-Desktop Execution Plan' 'NiriDesk · 一键零基础桌面安装计划')"
    printf '  Host Distro:   %s (id=%s, arch=%s, kernel=%s)\n' "${DISTRO_NAME}" "${DISTRO_ID}" "${HOST_ARCH}" "${HOST_KERNEL}"
    printf '  Profile:       %s (no_greeter=%s, no_reboot=%s, dry_run=%s)\n' "${profile}" "${no_greeter}" "${no_reboot}" "${dry_run}"
    printf '  CPU:           %s (%s, %s threads, topology=%s, microcode=%s)\n' \
        "${CPU_MODEL}" "${CPU_VENDOR}" "${CPU_CORES}" "${CPU_TOPOLOGY}" "${CPU_UCODE_PKG:-none}"

    local g
    for g in "${GPU_DISCOVERED_SUMMARY[@]}"; do
        printf '  GPU:           %s\n' "${g}"
    done
    printf '  GPU Packages:  %s\n' "${HW_GPU_PACKAGES[*]}"
    printf '  Laptop/Panel:  %s (battery=%s, backlight=%s)\n' "${IS_LAPTOP_OR_BACKLIGHT}" "${HAS_BATTERY}" "${HAS_BACKLIGHT}"
    printf '  Bluetooth:     %s\n' "${HAS_BLUETOOTH}"

    if (( ${#HIGH_RATE_USB_LONGNAMES[@]} > 0 )); then
        local idx
        for idx in "${!HIGH_RATE_USB_LONGNAMES[@]}"; do
            printf '  USB Audio:     %s (min=%s Hz, max=%s Hz -> headroom=%s, period=%s)\n' \
                "${HIGH_RATE_USB_LONGNAMES[$idx]}" \
                "${HIGH_RATE_USB_MIN_RATES[$idx]}" \
                "${HIGH_RATE_USB_MAX_RATES[$idx]}" \
                "${HIGH_RATE_USB_HEADROOMS[$idx]}" \
                "${HIGH_RATE_USB_PERIODS[$idx]}"
        done
    elif (( ${#MULTIRATE_USB_NOTES[@]} > 0 )); then
        local note
        for note in "${MULTIRATE_USB_NOTES[@]}"; do
            printf '  USB Audio:     %s (multi-rate; default 48 kHz ok)\n' "${note}"
        done
    else
        printf '  USB Audio:     no forced >= 96 kHz USB DAC detected\n'
    fi

    printf '  [multilib]:    currently=%s, effective=%s\n' "${MULTILIB_CURRENTLY_ENABLED}" "${EFFECTIVE_MULTILIB}"
    if [[ "${profile}" == "gaming" ]] && ! "${MULTILIB_CURRENTLY_ENABLED}"; then
        printf '  Pacman Repo:   will back up /etc/pacman.conf and enable [multilib]\n'
    fi

    printf '\n%s==> %s\n' "${prefix}" "$(msg_tr 'Planned Official Arch Packages' '计划同步与安装的 Arch 官方仓库软件包')"
    printf '  Total suite & hardware targets (%d): %s\n' "${#ALL_PLANNED_PACKAGES[@]}" "${ALL_PLANNED_PACKAGES[*]}"
    if "${skip_packages}"; then
        printf '  [skipped] --no-packages passed\n'
    elif (( ${#PACKAGES_TO_INSTALL[@]} > 0 )); then
        local p_cmd="sudo pacman -Syu --needed"
        "${confirmed}" && p_cmd="${p_cmd} --noconfirm"
        printf '  Missing / to install (%d): %s\n' "${#PACKAGES_TO_INSTALL[@]}" "${PACKAGES_TO_INSTALL[*]}"
        printf '  Command: %s -- %s\n' "${p_cmd}" "${PACKAGES_TO_INSTALL[*]}"
    else
        printf '  [ok] All %d target packages are already installed.\n' "${#ALL_PLANNED_PACKAGES[@]}"
    fi
    if (( ${#PACKAGES_SKIPPED_NOTES[@]} > 0 )); then
        local sn
        for sn in "${PACKAGES_SKIPPED_NOTES[@]}"; do
            printf '  [note] skipped %s\n' "${sn}"
        done
    fi

    printf '\n%s==> %s\n' "${prefix}" "$(msg_tr 'Planned Rust Build & User Desktop Deployment' '计划构建原生 Rust 组件并部署用户态配置')"
    local ctl_preview="${root}/control.sh install --no-packages"
    "${offline_mode}" && ctl_preview="${ctl_preview} --offline"
    "${dry_run}" && ctl_preview="${ctl_preview} --dry-run"
    printf '  Delegate: %s\n' "${ctl_preview}"
    printf '  User Audio Guard: %s/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf (512/48000 floor)\n' "${config_home}"
    if (( ${#HIGH_RATE_USB_LONGNAMES[@]} > 0 )); then
        printf '  User USB Guard:   %s/wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf (create if absent)\n' "${config_home}"
    fi
    if [[ -e "${config_home}/fcitx5/profile" || -L "${config_home}/fcitx5/profile" ]]; then
        printf '  Fcitx5 Profile:   [keep] %s/fcitx5/profile already exists (will NOT overwrite)\n' "${config_home}"
    else
        printf '  Fcitx5 Profile:   %s/fcitx5/profile (create non-destructive starter profile if fcitx5 installed)\n' "${config_home}"
    fi
    printf '  XDG Dirs:         xdg-user-dirs-update\n'

    printf '\n%s==> %s\n' "${prefix}" "$(msg_tr 'Planned System-Level Templates & Services' '计划部署系统级模板与系统服务')"
    printf '  [install 0755] /usr/local/bin/niridesk-greeter <- target/release/niridesk-greeter\n'
    if "${no_greeter}"; then
        printf '  [skip]         /etc/greetd/{config.toml,niri-greeter.kdl} & /etc/pam.d/greetd-greeter (--no-greeter)\n'
    else
        printf '  [install 0644] /etc/greetd/config.toml <- systemd/greetd/config.toml\n'
        printf '  [install 0644] /etc/greetd/niri-greeter.kdl <- systemd/greetd/niri-greeter.kdl\n'
        if [[ -e /etc/pam.d/greetd-greeter || -L /etc/pam.d/greetd-greeter ]]; then
            printf '  [keep]         /etc/pam.d/greetd-greeter already exists (will NOT overwrite)\n'
        else
            printf '  [create 0644]  /etc/pam.d/greetd-greeter <- systemd/greetd/pam-greetd-greeter (isolates greeter from keyring init)\n'
        fi
    fi
    print_keyring_pam_plan
    printf '  [install 0644] /etc/udev/rules.d/65-niridesk-rgb.rules <- systemd/udev/65-niridesk-rgb.rules (+ udevadm reload)\n'
    printf '  [install 0644] /etc/tmpfiles.d/99-niridesk-thp-madvise.conf <- systemd/tmpfiles/99-niridesk-thp-madvise.conf (+ systemd-tmpfiles --create)\n'

    if [[ -e /etc/systemd/zram-generator.conf.d/50-niridesk.conf || -L /etc/systemd/zram-generator.conf.d/50-niridesk.conf ]]; then
        printf '  [keep]         /etc/systemd/zram-generator.conf.d/50-niridesk.conf already exists (will NOT overwrite)\n'
    elif [[ -e /etc/systemd/zram-generator.conf || -L /etc/systemd/zram-generator.conf ]]; then
        printf '  [keep]         legacy /etc/systemd/zram-generator.conf already exists (will NOT overwrite)\n'
    else
        printf '  [create 0644]  /etc/systemd/zram-generator.conf.d/50-niridesk.conf (zstd, min(ram / 2, 16384))\n'
    fi
    if [[ -e /etc/sysctl.d/99-niridesk-studio.conf || -L /etc/sysctl.d/99-niridesk-studio.conf ]]; then
        printf '  [keep]         /etc/sysctl.d/99-niridesk-studio.conf already exists (will NOT overwrite)\n'
    else
        printf '  [create 0644]  /etc/sysctl.d/99-niridesk-studio.conf (vm.max_map_count=1048576, swappiness=60, vfs_cache_pressure=50) + sysctl --load\n'
    fi
    if "${SNAPPER_PRESENT}"; then
        printf '  [install 0644] /etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf <- systemd/system/snapper-cleanup-retry.conf\n'
    else
        printf '  [skip]         snapper-cleanup retry drop-in (snapper not installed)\n'
    fi

    printf '  Services:      NetworkManager.service, power-profiles-daemon.service, fstrim.timer, systemd-oomd.service\n'
    case "${FIREWALL_STATUS}" in
        inactive)
            printf '  Firewall:      will allow SSH if active, configure ufw default deny incoming, ufw --force enable, and enable ufw.service\n'
            ;;
        ufw|firewalld)
            printf '  Firewall:      %s already active (preserving existing firewall rules)\n' "${FIREWALL_STATUS}"
            ;;
    esac
    if "${HAS_BLUETOOTH}"; then
        printf '  Bluetooth:     will enable bluetooth.service (and set Experimental = true in /etc/bluetooth/main.conf with backup)\n'
    else
        printf '  Bluetooth:     no Bluetooth adapter detected (skipping bluetooth.service)\n'
    fi
    if "${no_greeter}"; then
        printf '  Display Mgr:   skipped (--no-greeter)\n'
    else
        printf '  Display Mgr:   will disable conflicting sddm/gdm/lightdm if enabled, and enable greetd.service\n'
    fi
}

# ------------------------------------------------------------------------------
# Section 4b · Idempotent GNOME Keyring PAM Auto-Unlock Helpers
# ------------------------------------------------------------------------------
PAM_GNOME_KEYRING_SO="${PAM_GNOME_KEYRING_SO:-/usr/lib/security/pam_gnome_keyring.so}"

pam_file_has_keyring_rule() {
    local pam_file="$1"
    local rule_type="$2"
    local require_auto_start="${3:-false}"
    [[ -r "${pam_file}" ]] || return 1
    LC_ALL=C awk -v rtype="${rule_type}" -v req_auto="${require_auto_start}" '
        {
            line = $0
            sub(/#.*/, "", line)
            n = split(line, f, /[[:space:]]+/)
            if (n < 3) next
            t = f[1]
            sub(/^-/, "", t)
            if (t != rtype) next
            has_mod = 0
            has_auto = 0
            for (i = 2; i <= n; i++) {
                if (f[i] == "pam_gnome_keyring.so" || f[i] ~ /\/pam_gnome_keyring\.so$/) has_mod = 1
                if (f[i] == "auto_start") has_auto = 1
            }
            if (has_mod && (req_auto != "true" || has_auto)) {
                found = 1
                exit 0
            }
        }
        END { exit(found ? 0 : 1) }
    ' "${pam_file}"
}

# Preserve every existing line in `/etc/pam.d/greetd`, inserting only missing
# `pam_gnome_keyring.so` `auth` / `session ... auto_start` lines right after
# `system-local-login` (or after the final rule of that type). Idempotent.
render_greetd_pam_with_keyring() {
    local src_file="$1"
    local need_auth=1 need_session=1
    pam_file_has_keyring_rule "${src_file}" auth false && need_auth=0
    pam_file_has_keyring_rule "${src_file}" session true && need_session=0

    if (( need_auth == 0 && need_session == 0 )); then
        cat -- "${src_file}"
        return 0
    fi

    LC_ALL=C awk -v need_auth="${need_auth}" -v need_session="${need_session}" '
        {
            lines[NR] = $0
            clean = $0
            sub(/#.*/, "", clean)
            n = split(clean, f, /[[:space:]]+/)
            if (n >= 2) {
                t = f[1]
                sub(/^-/, "", t)
                if (t == "auth") {
                    last_auth = NR
                    if (clean ~ /system-local-login/) anchor_auth = NR
                } else if (t == "session") {
                    last_session = NR
                    if (clean ~ /system-local-login/) anchor_session = NR
                }
            }
        }
        END {
            ins_auth = (anchor_auth > 0) ? anchor_auth : last_auth
            ins_session = (anchor_session > 0) ? anchor_session : last_session
            for (i = 1; i <= NR; i++) {
                print lines[i]
                if (need_auth && ins_auth == i) {
                    print "auth       optional     pam_gnome_keyring.so"
                    need_auth = 0
                }
                if (need_session && ins_session == i) {
                    print "session    optional     pam_gnome_keyring.so auto_start"
                    need_session = 0
                }
            }
            if (need_auth) {
                print "auth       optional     pam_gnome_keyring.so"
            }
            if (need_session) {
                print "session    optional     pam_gnome_keyring.so auto_start"
            }
        }
    ' "${src_file}"
}

# Preserve every existing line in `/etc/pam.d/passwd`, inserting
# `password optional pam_gnome_keyring.so` after `system-auth` (or last password line).
render_passwd_pam_with_keyring() {
    local src_file="$1"
    if pam_file_has_keyring_rule "${src_file}" password false; then
        cat -- "${src_file}"
        return 0
    fi

    LC_ALL=C awk '
        {
            lines[NR] = $0
            clean = $0
            sub(/#.*/, "", clean)
            n = split(clean, f, /[[:space:]]+/)
            if (n >= 2) {
                t = f[1]
                sub(/^-/, "", t)
                if (t == "password") {
                    last_pw = NR
                    if (clean ~ /system-auth/) anchor_pw = NR
                }
            }
        }
        END {
            ins_pw = (anchor_pw > 0) ? anchor_pw : last_pw
            done_pw = 0
            for (i = 1; i <= NR; i++) {
                print lines[i]
                if (!done_pw && ins_pw == i) {
                    print "password\toptional\tpam_gnome_keyring.so"
                    done_pw = 1
                }
            }
            if (!done_pw) {
                print "password\toptional\tpam_gnome_keyring.so"
            }
        }
    ' "${src_file}"
}

print_keyring_pam_plan() {
    if [[ ! -f "${PAM_GNOME_KEYRING_SO}" ]]; then
        printf '  [pending]      Keyring PAM auto-unlock (%s will be configured after gnome-keyring installs)\n' "${PAM_GNOME_KEYRING_SO}"
        return 0
    fi
    if ! "${no_greeter}"; then
        if [[ -r /etc/pam.d/greetd ]]; then
            if pam_file_has_keyring_rule /etc/pam.d/greetd auth false && pam_file_has_keyring_rule /etc/pam.d/greetd session true; then
                printf '  [ok]           /etc/pam.d/greetd already unlocks GNOME Keyring on login\n'
            else
                printf '  [patch 0644]   /etc/pam.d/greetd (backup + preserve existing rules + add pam_gnome_keyring.so auth/session)\n'
            fi
        else
            printf '  [pending]      /etc/pam.d/greetd (will patch after greetd package install if pam_gnome_keyring.so is present)\n'
        fi
    fi
    if [[ -r /etc/pam.d/passwd ]]; then
        if pam_file_has_keyring_rule /etc/pam.d/passwd password false; then
            printf '  [ok]           /etc/pam.d/passwd already syncs GNOME Keyring password\n'
        else
            printf '  [patch 0644]   /etc/pam.d/passwd (backup + preserve existing rules + add pam_gnome_keyring.so password)\n'
        fi
    fi
}

configure_keyring_pam_autounlock() {
    if [[ ! -f "${PAM_GNOME_KEYRING_SO}" ]]; then
        printf '  [skip] %s not found; skipping GNOME Keyring PAM auto-unlock.\n' "${PAM_GNOME_KEYRING_SO}"
        return 0
    fi

    local tmp_pam=""
    if ! "${no_greeter}" && [[ -r /etc/pam.d/greetd ]]; then
        if pam_file_has_keyring_rule /etc/pam.d/greetd auth false && pam_file_has_keyring_rule /etc/pam.d/greetd session true; then
            printf '  [ok] /etc/pam.d/greetd already configures pam_gnome_keyring.so\n'
        else
            tmp_pam="$(make_temp_file "niridesk-pam-greetd")"
            render_greetd_pam_with_keyring /etc/pam.d/greetd > "${tmp_pam}"
            if pam_file_has_keyring_rule "${tmp_pam}" auth false && pam_file_has_keyring_rule "${tmp_pam}" session true; then
                backup_system_file_if_present /etc/pam.d/greetd
                sudo install -Dm0644 -o root -g root -- "${tmp_pam}" /etc/pam.d/greetd
                printf '  [ok] patched /etc/pam.d/greetd with pam_gnome_keyring.so (preserving existing rules)\n'
            else
                printf '  [warn] skipped /etc/pam.d/greetd patch: generated output failed self-check\n' >&2
            fi
        fi
    fi

    if [[ -r /etc/pam.d/passwd ]]; then
        if pam_file_has_keyring_rule /etc/pam.d/passwd password false; then
            printf '  [ok] /etc/pam.d/passwd already configures pam_gnome_keyring.so\n'
        else
            tmp_pam="$(make_temp_file "niridesk-pam-passwd")"
            render_passwd_pam_with_keyring /etc/pam.d/passwd > "${tmp_pam}"
            if pam_file_has_keyring_rule "${tmp_pam}" password false; then
                backup_system_file_if_present /etc/pam.d/passwd
                sudo install -Dm0644 -o root -g root -- "${tmp_pam}" /etc/pam.d/passwd
                printf '  [ok] patched /etc/pam.d/passwd with pam_gnome_keyring.so (preserving existing rules)\n'
            else
                printf '  [warn] skipped /etc/pam.d/passwd patch: generated output failed self-check\n' >&2
            fi
        fi
    fi
}

# ------------------------------------------------------------------------------
# Section 5 · Live Mutating Steps (Never Invoked Under --dry-run)
# ------------------------------------------------------------------------------
BACKUP_TS="$(date -u +%Y%m%dT%H%M%SZ)"
SYS_BACKUP_ROOT="/var/backups/niridesk/${BACKUP_TS}"

backup_system_file_if_present() {
    local dest="$1"
    if sudo test -e "${dest}" || sudo test -L "${dest}"; then
        local rel="${dest#/}"
        local bak="${SYS_BACKUP_ROOT}/${rel}"
        sudo mkdir -p -- "$(dirname -- "${bak}")"
        sudo cp -a -- "${dest}" "${bak}"
        printf '  [backup] %s -> %s\n' "${dest}" "${bak}"
    fi
}

enable_multilib_repo() {
    [[ -f /etc/pacman.conf ]] || fail "Missing /etc/pacman.conf"
    if is_multilib_enabled_in_conf /etc/pacman.conf; then
        return 0
    fi

    printf '%s\n' "$(msg_tr '==> Enabling [multilib] repository in /etc/pacman.conf...' '==> 正在启用 /etc/pacman.conf 中的 [multilib] 32 位软件源...')"
    backup_system_file_if_present /etc/pacman.conf

    local tmp_conf
    tmp_conf="$(make_temp_file "niridesk-pacman-conf")"
    LC_ALL=C awk '
        BEGIN { state = 0; enabled = 0 }
        {
            if (state == 0 && $0 ~ /^[[:space:]]*#[[:space:]]*\[multilib\][[:space:]]*$/) {
                print "[multilib]"
                state = 1
                enabled = 1
                next
            }
            if (state == 1) {
                if ($0 ~ /^[[:space:]]*#[[:space:]]*Include[[:space:]]*=/) {
                    sub(/^[[:space:]]*#[[:space:]]*/, "", $0)
                    print $0
                    state = 0
                    next
                }
                if ($0 ~ /^[[:space:]]*$/ || $0 ~ /^[[:space:]]*#/) {
                    print $0
                    next
                }
                state = 0
            }
            print $0
        }
        END {
            if (!enabled) {
                print ""
                print "[multilib]"
                print "Include = /etc/pacman.d/mirrorlist"
            }
        }
    ' /etc/pacman.conf > "${tmp_conf}"

    is_multilib_enabled_in_conf "${tmp_conf}" || fail "Failed to generate valid [multilib] pacman.conf"
    sudo install -Dm0644 -- "${tmp_conf}" /etc/pacman.conf
    printf '  [ok] [multilib] enabled in /etc/pacman.conf\n'
}

install_system_template() {
    local src="$1"
    local dest="$2"
    local mode="$3"
    local only_if_absent="${4:-false}"

    [[ -f "${src}" ]] || fail "Missing system template source: ${src}"

    if "${only_if_absent}"; then
        if [[ -e "${dest}" || -L "${dest}" ]] || sudo test -e "${dest}" || sudo test -L "${dest}"; then
            printf '  [keep] %s already exists; leaving untouched.\n' "${dest}"
            return 1
        fi
        sudo install -Dm"${mode}" -- "${src}" "${dest}"
        printf '  [created] %s (mode %s)\n' "${dest}" "${mode}"
        return 0
    fi

    if sudo test -f "${dest}" && ! sudo test -L "${dest}" && sudo cmp -s -- "${src}" "${dest}"; then
        printf '  [up-to-date] %s\n' "${dest}"
        return 1
    fi

    backup_system_file_if_present "${dest}"
    sudo install -Dm"${mode}" -- "${src}" "${dest}"
    printf '  [installed] %s (mode %s)\n' "${dest}" "${mode}"
    return 0
}

unit_exists() {
    local unit="$1"
    [[ -e "/usr/lib/systemd/system/${unit}" || -e "/etc/systemd/system/${unit}" ]] \
        || systemctl cat -- "${unit}" >/dev/null 2>&1
}

enable_unit_safely() {
    local unit="$1"
    local allow_now="$2"
    local is_booted="$3"

    if ! unit_exists "${unit}"; then
        printf '  [skip] %s (unit not installed)\n' "${unit}"
        return 0
    fi

    if "${is_booted}" && [[ "${allow_now}" == "true" ]]; then
        if sudo systemctl enable --now -- "${unit}"; then
            printf '  [enabled+started] %s\n' "${unit}"
        else
            printf '  [warn] failed to enable/start %s (continuing safely)\n' "${unit}" >&2
        fi
    else
        if sudo systemctl enable -- "${unit}"; then
            printf '  [enabled] %s\n' "${unit}"
        else
            printf '  [warn] failed to enable %s (continuing safely)\n' "${unit}" >&2
        fi
    fi
}

run_live_bootstrap() {
    [[ "${EUID}" -ne 0 ]] || fail "$(msg_tr 'Run as your regular desktop user, never as root/sudo.' '请以普通桌面用户身份运行，切勿直接使用 root 或 sudo ./bootstrap.sh。')"
    command -v flock >/dev/null 2>&1 || fail "flock (util-linux) is required."
    command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Arch packages and system templates."

    [[ ! -L "${state_dir}" ]] || fail "State directory ${state_dir} must not be a symlink."
    mkdir -p -- "${state_dir}"
    [[ ! -L "${state_dir}/bootstrap.lock" ]] || fail "Lock file ${state_dir}/bootstrap.lock must not be a symlink."
    (umask 077 && : >> "${state_dir}/bootstrap.lock")
    exec 8>>"${state_dir}/bootstrap.lock"
    flock -n 8 || fail "Another bootstrap.sh operation is currently running."

    if ! "${confirmed}"; then
        [[ -t 0 && -t 1 ]] || fail "Pass --yes to confirm non-interactive installation."
        local answer=""
        printf '\n'
        read -r -p "$(msg_tr 'Proceed with installation and system cutover? [y/N] ' '确认按上述计划开始一键安装与系统配置？ [y/N] ')" answer || exit 0
        case "${answer}" in
            y|Y|yes|YES) ;;
            *) printf '%s\n' "$(msg_tr 'Cancelled.' '已取消。')"; exit 0 ;;
        esac
    fi

    printf '%s\n' "$(msg_tr '==> Requesting sudo verification...' '==> 正在校验 sudo 管理员权限...')"
    sudo -v || fail "sudo authentication failed."

    # Step 1: Enable [multilib] (gaming) & install official Arch packages via full sync.
    if ! "${skip_packages}"; then
        if [[ "${profile}" == "gaming" ]] && ! "${MULTILIB_CURRENTLY_ENABLED}"; then
            enable_multilib_repo
        fi
        if (( ${#PACKAGES_TO_INSTALL[@]} > 0 )); then
            printf '%s\n' "$(msg_tr '==> Syncing & installing official Arch packages (pacman -Syu --needed)...' '==> 正在同步并安装 Arch 官方仓库软件包 (pacman -Syu --needed)...')"
            local pacman_args=(-Syu --needed)
            "${confirmed}" && pacman_args+=(--noconfirm)
            sudo pacman "${pacman_args[@]}" -- "${PACKAGES_TO_INSTALL[@]}"
        else
            printf '%s\n' "$(msg_tr '==> All target Arch packages are already installed.' '==> 所有目标 Arch 软件包均已就绪。')"
        fi
    fi

    # Step 2: Build 9 native Rust binaries & deploy user configs via control.sh.
    printf '%s\n' "$(msg_tr '==> Building native Rust binaries & deploying user configs via control.sh...' '==> 正在编译原生 Rust 组件并部署用户配置 (control.sh install --no-packages)...')"
    local ctl_args=(install --no-packages)
    "${offline_mode}" && ctl_args+=(--offline)
    "${root}/control.sh" "${ctl_args[@]}"

    # Step 3: User-level PipeWire/WirePlumber XRUN guards & XDG user directories.
    printf '%s\n' "$(msg_tr '==> Configuring user PipeWire audio guard & XDG directories...' '==> 正在配置用户态 PipeWire 防爆音地板与 XDG 标准目录...')"
    local audio_changed=false
    local pulse_conf="${config_home}/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf"
    local pulse_body
    pulse_body="$(render_pipewire_pulse_wine_conf)"
    if [[ ! -f "${pulse_conf}" || -L "${pulse_conf}" ]] || [[ "$(<"${pulse_conf}")" != "${pulse_body}" ]]; then
        atomic_write_user_file "${pulse_conf}" "${pulse_body}"
        printf '  [wrote] %s\n' "${pulse_conf}"
        audio_changed=true
    else
        printf '  [up-to-date] %s\n' "${pulse_conf}"
    fi

    if (( ${#HIGH_RATE_USB_LONGNAMES[@]} > 0 )); then
        local wp_conf="${config_home}/wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf"
        if [[ ! -e "${wp_conf}" && ! -L "${wp_conf}" ]]; then
            local wp_body
            wp_body="$(render_wireplumber_usb_guard_conf)"
            atomic_write_user_file "${wp_conf}" "${wp_body}"
            printf '  [created] %s\n' "${wp_conf}"
            audio_changed=true
        else
            printf '  [keep] %s already exists\n' "${wp_conf}"
        fi
    fi

    if "${audio_changed}" && command -v systemctl >/dev/null 2>&1; then
        if run_with_timeout 5 systemctl --user is-active --quiet wireplumber.service 2>/dev/null; then
            run_with_timeout 8 systemctl --user try-restart wireplumber.service pipewire-pulse.service >/dev/null 2>&1 || true
        fi
    fi

    if command -v fcitx5 >/dev/null 2>&1; then
        local fcitx_profile="${config_home}/fcitx5/profile"
        if [[ ! -e "${fcitx_profile}" && ! -L "${fcitx_profile}" ]]; then
            local starter_im starter_profile
            starter_im="$(pick_fcitx5_starter_im)"
            starter_profile="$(render_fcitx5_starter_profile "${starter_im}")"
            atomic_write_user_file "${fcitx_profile}" "${starter_profile}"
            printf '  [created] %s (starter IM: %s)\n' "${fcitx_profile}" "${starter_im}"
        else
            printf '  [keep] %s already exists\n' "${fcitx_profile}"
        fi
    fi

    if command -v xdg-user-dirs-update >/dev/null 2>&1; then
        xdg-user-dirs-update || true
        printf '  [ok] xdg-user-dirs-update completed\n'
    fi

    # Step 4: Refresh sudo credentials after Rust LTO build and apply system templates.
    printf '%s\n' "$(msg_tr '==> Installing system templates (/usr/local/bin, /etc)...' '==> 正在部署系统级模板文件（/usr/local/bin 与 /etc）...')"
    sudo -v || fail "sudo authentication expired or failed."

    local greeter_bin="${root}/target/release/niridesk-greeter"
    install_system_template "${greeter_bin}" /usr/local/bin/niridesk-greeter 0755 false || true

    if ! "${no_greeter}"; then
        install_system_template "${root}/systemd/greetd/config.toml" /etc/greetd/config.toml 0644 false || true
        install_system_template "${root}/systemd/greetd/niri-greeter.kdl" /etc/greetd/niri-greeter.kdl 0644 false || true
        install_system_template "${root}/systemd/greetd/pam-greetd-greeter" /etc/pam.d/greetd-greeter 0644 true || true
    fi
    configure_keyring_pam_autounlock

    if install_system_template "${root}/systemd/udev/65-niridesk-rgb.rules" /etc/udev/rules.d/65-niridesk-rgb.rules 0644 false; then
        if command -v udevadm >/dev/null 2>&1; then
            sudo udevadm control --reload-rules || true
            sudo udevadm trigger --subsystem-match=hidraw --subsystem-match=usb || true
        fi
    fi

    install_system_template "${root}/systemd/tmpfiles/99-niridesk-thp-madvise.conf" /etc/tmpfiles.d/99-niridesk-thp-madvise.conf 0644 false || true
    if command -v systemd-tmpfiles >/dev/null 2>&1; then
        sudo systemd-tmpfiles --create /etc/tmpfiles.d/99-niridesk-thp-madvise.conf || true
    fi

    local zram_tmp zram_created=false
    if [[ -e /etc/systemd/zram-generator.conf || -L /etc/systemd/zram-generator.conf ]] || sudo test -e /etc/systemd/zram-generator.conf || sudo test -L /etc/systemd/zram-generator.conf; then
        printf '  [keep] legacy /etc/systemd/zram-generator.conf already exists; leaving untouched.\n'
    else
        zram_tmp="$(make_temp_file "niridesk-zram")"
        render_zram_conf > "${zram_tmp}"
        if install_system_template "${zram_tmp}" /etc/systemd/zram-generator.conf.d/50-niridesk.conf 0644 true; then
            zram_created=true
        fi
    fi

    local sysctl_tmp
    sysctl_tmp="$(make_temp_file "niridesk-sysctl")"
    render_sysctl_studio_conf > "${sysctl_tmp}"
    if install_system_template "${sysctl_tmp}" /etc/sysctl.d/99-niridesk-studio.conf 0644 true; then
        if command -v sysctl >/dev/null 2>&1; then
            sudo sysctl --load=/etc/sysctl.d/99-niridesk-studio.conf || true
        fi
    fi

    local systemd_reload_needed=false
    detect_snapper_state
    if "${SNAPPER_PRESENT}"; then
        if install_system_template \
            "${root}/systemd/system/snapper-cleanup-retry.conf" \
            /etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf \
            0644 \
            false; then
            systemd_reload_needed=true
        fi
    fi

    local is_booted=false
    [[ -d /run/systemd/system ]] && is_booted=true

    if "${is_booted}" && { "${zram_created}" || "${systemd_reload_needed}"; }; then
        sudo systemctl daemon-reload || true
    fi
    if "${is_booted}" && "${zram_created}"; then
        sudo systemctl start dev-zram0.swap || true
    fi

    # Step 5: Safely enable essential system services.
    printf '%s\n' "$(msg_tr '==> Enabling essential system services...' '==> 正在按需安全启用系统级服务...')"
    local nm_now=true
    if "${is_booted}" && systemctl is-active --quiet systemd-networkd.service 2>/dev/null; then
        # Avoid interrupting an active systemd-networkd link during SSH/TTY installation.
        nm_now=false
    fi
    enable_unit_safely NetworkManager.service "${nm_now}" "${is_booted}"

    if "${is_booted}" && { systemctl is-active --quiet tuned-ppd.service 2>/dev/null || systemctl is-active --quiet tlp-pd.service 2>/dev/null; }; then
        printf '  [keep] existing power profile daemon (tuned-ppd/tlp-pd) is active; skipping power-profiles-daemon.service\n'
    else
        enable_unit_safely power-profiles-daemon.service true "${is_booted}"
    fi

    enable_unit_safely fstrim.timer true "${is_booted}"
    enable_unit_safely systemd-oomd.service true "${is_booted}"

    detect_firewall_state
    if [[ "${FIREWALL_STATUS}" == "inactive" ]]; then
        if command -v ufw >/dev/null 2>&1; then
            if [[ -n "${SSH_CONNECTION:-}" ]] \
                || (command -v systemctl >/dev/null 2>&1 && (systemctl is-enabled --quiet sshd.service 2>/dev/null || systemctl is-active --quiet sshd.service 2>/dev/null)); then
                sudo ufw allow OpenSSH || sudo ufw allow 22/tcp || true
                printf '  [ok] allowed SSH through ufw before enabling firewall\n'
            fi
            sudo ufw default deny incoming
            sudo ufw --force enable \
                || printf '  [warn] ufw enable deferred (e.g. chroot or kernel netfilter unavailable)\n' >&2
            enable_unit_safely ufw.service true "${is_booted}"
        else
            printf '  [warn] ufw command not found; skipping firewall activation\n' >&2
        fi
    else
        printf '  [keep] firewall already active (%s); leaving untouched.\n' "${FIREWALL_STATUS}"
    fi

    if "${HAS_BLUETOOTH}"; then
        if [[ -L /etc/bluetooth/main.conf ]]; then
            printf '  [keep] /etc/bluetooth/main.conf is a symlink; skipping Experimental patch to avoid replacing dotfile link.\n' >&2
        elif [[ -f /etc/bluetooth/main.conf ]]; then
            local bt_src bt_tmp
            bt_src="$(make_temp_file "niridesk-bt-src")"
            bt_tmp="$(make_temp_file "niridesk-bt-main")"
            # Redirect targets user-owned temp file `${bt_src}`; only `cat` needs sudo.
            # shellcheck disable=SC2024
            if sudo cat /etc/bluetooth/main.conf > "${bt_src}" 2>/dev/null; then
                if ! grep -Eq '^[[:space:]]*Experimental[[:space:]]*=[[:space:]]*true' "${bt_src}"; then
                    if grep -Eq '^[[:space:]]*Experimental[[:space:]]*=[[:space:]]*false' "${bt_src}"; then
                        sed -E '0,/^[[:space:]]*Experimental[[:space:]]*=[[:space:]]*false.*/s//Experimental = true/' "${bt_src}" > "${bt_tmp}"
                    elif grep -Eq '^[[:space:]]*#[[:space:]]*Experimental[[:space:]]*=' "${bt_src}"; then
                        sed -E '0,/^[[:space:]]*#[[:space:]]*Experimental[[:space:]]*=.*/s//Experimental = true/' "${bt_src}" > "${bt_tmp}"
                    elif grep -Eq '^\[General\]' "${bt_src}"; then
                        awk '/^\[General\]/{print; print "Experimental = true"; next} {print}' "${bt_src}" > "${bt_tmp}"
                    else
                        { cat "${bt_src}"; printf '\n[General]\nExperimental = true\n'; } > "${bt_tmp}"
                    fi
                    install_system_template "${bt_tmp}" /etc/bluetooth/main.conf 0644 false || true
                fi
            fi
        fi
        enable_unit_safely bluetooth.service true "${is_booted}"
    fi

    if ! "${no_greeter}"; then
        if unit_exists greetd.service; then
            local dm
            for dm in sddm.service gdm.service lightdm.service ly.service lxdm.service; do
                if systemctl is-enabled --quiet "${dm}" 2>/dev/null; then
                    sudo systemctl disable -- "${dm}"
                    printf '  [disabled] conflicting display manager %s\n' "${dm}"
                fi
            done
            # Never use --now when switching display managers so an active session is not terminated mid-script.
            sudo systemctl enable --force -- greetd.service
            printf '  [enabled] greetd.service (activates on next boot/reboot)\n'
        else
            printf '  [warn] greetd.service not found; skipping display manager activation\n' >&2
        fi
    fi

    # Step 6: Summary & optional reboot offer.
    local greeter_note="greetd + /usr/local/bin/niridesk-greeter"
    "${no_greeter}" && greeter_note="skipped (--no-greeter)"
    printf '\n'
    printf '========================================================================\n'
    printf '%s\n' "$(msg_tr '  NiriDesk Zero-to-Desktop Bootstrap Complete!' '  NiriDesk 一键全桌面部署全部完成！')"
    printf '========================================================================\n'
    printf '  - Binaries:   %s/{niridesk-shell,niridesk-studio,niridesk-ctl,...}\n' "${bin_home}"
    printf '  - Greeter:    %s\n' "${greeter_note}"
    printf '  - Chinese IME: fcitx5 + fcitx5-rime (Wayland text-input-v3 ready)\n'
    if [[ ":${PATH}:" != *":${bin_home}:"* ]]; then
        printf '  - PATH Note:  Add %s to your shell PATH if needed (e.g. fish_add_path %s)\n' "${bin_home}" "${bin_home}"
    fi
    printf '  - Quick Tip:  Run niridesk-studio inside Niri for All-in-One OS control & 1-click checks.\n'

    if ! "${no_reboot}" && ! "${confirmed}" && [[ -t 0 && -t 1 ]] && "${is_booted}"; then
        local rb=""
        printf '\n'
        read -r -p "$(msg_tr 'Reboot now to enter the greetd graphical login? [y/N] ' '是否立即重启以进入 greetd 图形登录界面？ [y/N] ')" rb || return 0
        case "${rb}" in
            y|Y|yes|YES)
                sudo systemctl reboot
                ;;
            *)
                printf '%s\n' "$(msg_tr 'Reboot whenever ready via "sudo systemctl reboot".' '准备就绪后可执行 "sudo systemctl reboot" 重启进入桌面。')"
                ;;
        esac
    fi
}

# ------------------------------------------------------------------------------
# Main Flow
# ------------------------------------------------------------------------------
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    # Show guided bilingual suite picker when run interactively without explicit --profile or --yes.
    if ! "${profile_explicit}" && ! "${confirmed}" && [[ -t 0 && -t 1 ]]; then
        choose_profile_interactive
    fi
    detect_distro_info
    detect_cpu_info
    detect_multilib_state
    detect_gpu_info
    detect_peripherals_and_audio
    detect_firewall_state
    detect_snapper_state
    build_package_plan

    print_bootstrap_plan

    if "${dry_run}"; then
        printf '\n[dry-run] Complete; no packages, files, or services were modified (sudo not invoked).\n'
        exit 0
    fi

    run_live_bootstrap
fi
