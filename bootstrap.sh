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
#     builds & deploys 9 user binaries + user configs via `./control.sh install --no-packages`,
#     configures PipeWire/WirePlumber audio XRUN headroom & XDG dirs, and applies system templates
#     (`/usr/local/bin/niridesk-greeter`, `greetd`, `udev`, `tmpfiles`, `zram`, `sysctl`, `snapper`)
#     plus essential system services.
#
# Managed Targets:
#   - Optional `/etc/pacman.conf` (`[multilib]` enabled with timestamped backup on `full` profile)
#   - `/usr/local/bin/niridesk-{greeter,scheduler}` (0755, no setuid or file capabilities)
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


# shellcheck source=tools/lib/common.sh
source "${root}/tools/lib/common.sh"
ui_lang="$(detect_ui_language)"

# shellcheck source=tools/lib/bootstrap-hw.sh
source "${root}/tools/lib/bootstrap-hw.sh"
# shellcheck source=tools/lib/bootstrap-render.sh
source "${root}/tools/lib/bootstrap-render.sh"
# shellcheck source=tools/lib/bootstrap-pam.sh
source "${root}/tools/lib/bootstrap-pam.sh"

usage() {
    if [[ "${ui_lang}" == "zh_CN" ]]; then
        cat <<'HELP'
NiriDesk · x86_64 Arch Linux 零基础一键桌面引导安装器 (Zero-to-Desktop)

用法:
  ./bootstrap.sh [选项]
  ./control.sh bootstrap [选项]

选项:
  --profile <suite>   选择安装档位: lite | standard (默认推荐) | full（严格超集 lite ⊂ standard ⊂ full）
                        - lite:     轻量完备档（完整 NiriDesk 核心 + 驱动/音频/输入法 + Nautilus/Loupe/File-Roller）
                        - standard: 标准主力档 [默认]（含 lite + Firefox/Evince/Zed/Neovim/Yazi/CUPS/MangoHud/GameMode 等）
                        - full:     全量满血旗舰档（含 standard + Docker/Podman/KVM/Flatpak/[multilib] Steam/Snapper/fwupd/OBS/GIMP/LibreOffice）
                        旧别名兼容映射: minimal->lite, desktop->standard, gaming/creator->full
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
  --profile <suite>   Select tier: lite | standard (default) | full (strict superset: lite ⊂ standard ⊂ full)
                        - lite:     Complete lightweight desktop (NiriDesk core + drivers/IME + Nautilus/Loupe/File-Roller)
                        - standard: Everyday primary desktop [default] (lite + Firefox/Evince/Zed/Neovim/Yazi/CUPS/MangoHud/GameMode)
                        - full:     Full all-in-one suite (standard + Docker/Podman/KVM/Flatpak/[multilib] Steam/Snapper/fwupd/OBS/GIMP/LibreOffice)
                        Legacy alias mapping: minimal->lite, desktop->standard, gaming/creator->full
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

profile="standard"
# shellcheck disable=SC2034 # read by tools/lib/bootstrap-render.sh
profile_alias_from=""
profile_explicit=false
confirmed=false
dry_run=false
no_greeter=false
no_reboot=false
skip_packages=false
offline_mode=false

validate_profile() {
    case "$1" in
        lite|standard|full)
            profile="$1"
            profile_alias_from=""
            ;;
        minimal)
            profile="lite"
            profile_alias_from="$1"
            printf '[note] Legacy profile "%s" mapped to "%s".\n' "$1" "${profile}" >&2
            ;;
        desktop)
            profile="standard"
            profile_alias_from="$1"
            printf '[note] Legacy profile "%s" mapped to "%s".\n' "$1" "${profile}" >&2
            ;;
        gaming|creator)
            profile="full"
            profile_alias_from="$1"
            printf '[note] Legacy profile "%s" mapped to "%s".\n' "$1" "${profile}" >&2
            ;;
        *)
            printf 'Error: invalid profile "%s" (expected lite, standard, or full; legacy aliases: minimal, desktop, gaming, creator).\n' "$1" >&2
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
            profile_explicit=true
            shift 2
            ;;
        --profile=*)
            val="${1#--profile=}"
            validate_profile "${val}"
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
    printf '请选择安装档位（均为严格递进超集 lite ⊂ standard ⊂ full，0 AUR）：\n\n'
    printf '  1. 标准主力档 [★ 默认推荐] · Standard Desktop [Recommended]\n'
    printf '     完整日常桌面：Niri + Studio + 浏览器/文档/Zed/Neovim/Yazi/CUPS 打印/MangoHud/GameMode\n\n'
    printf '  2. 轻量完备档 · Lite Complete Desktop\n'
    printf '     极简完整闭环：Niri + Studio + 驱动/音频/中文输入法 + Nautilus/Loupe/File-Roller\n\n'
    printf '  3. 全量满血旗舰档 · Full All-in-One Suite\n'
    printf '     全栈满血：包含标准主力档 + Docker/Podman/KVM/Flatpak/[multilib] Steam/Snapper/fwupd/OBS/GIMP/LibreOffice\n\n'
    printf '  0. 退出安装 / Exit\n\n'

    while true; do
        if ! read -r -p '请输入序号 [默认 1] / Enter choice [1]: ' choice; then
            exit 0
        fi
        # shellcheck disable=SC2034 # profile_alias_from read by tools/lib/bootstrap-render.sh
        case "${choice}" in
            ""|1) profile="standard"; profile_alias_from=""; return 0 ;;
            2) profile="lite"; profile_alias_from=""; return 0 ;;
            3) profile="full"; profile_alias_from=""; return 0 ;;
            0|q|Q) printf '%s\n' "$(msg_tr 'Cancelled.' '已取消安装。')"; exit 0 ;;
            *) printf '%s\n' "$(msg_tr 'Please enter 1, 2, 3, or 0.' '请输入 1、2、3 或 0。')" ;;
        esac
    done
}

# (Interactive suite picker is invoked inside Main Flow only when executed directly.)

# ------------------------------------------------------------------------------
# Section 1 · Live Bootstrap Execution (Regular User, flock Lock & sudo)
# ------------------------------------------------------------------------------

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

    # Step 1: Enable [multilib] (full tier) & install official Arch packages via full sync.
    if ! "${skip_packages}"; then
        if [[ "${profile}" == "full" ]] && ! "${MULTILIB_CURRENTLY_ENABLED}"; then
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

    # Step 2: Build workspace and link 9 user binaries & deploy user configs via control.sh.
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

    # Only the system installation owns the priority helper. Studio will not
    # elevate a user path or silently fall back to renice after authentication.
    install_system_template "${root}/target/release/niridesk-scheduler" /usr/local/bin/niridesk-scheduler 0755 false || true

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

    if [[ "${profile}" == "standard" || "${profile}" == "full" ]] && unit_exists cups.socket; then
        enable_unit_safely cups.socket true "${is_booted}"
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

    # Record deployed 3-tier profile for Studio Health Audit & Onboarding Strip (live mode only).
    local recorded_ts
    recorded_ts="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    atomic_write_user_file "${state_dir}/bootstrap-profile.json" \
        "{\"profile\":\"${profile}\",\"recorded_at\":\"${recorded_ts}\"}"$'\n'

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
