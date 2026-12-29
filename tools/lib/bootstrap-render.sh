#!/usr/bin/env bash
# Package manifest loader, package planner, config template renderers, and dry-run plan printer
# for `bootstrap.sh`.
#
# Responsibility:
#   - Parses `packages.txt` `# bootstrap <suite> <pkg>` annotations with built-in official-repo
#     fallbacks, builds the deduplicated install plan, renders ZRAM/sysctl/PipeWire/WirePlumber/
#     Fcitx5 configs safely, and prints the bilingual bootstrap execution summary.
# Boundaries:
#   - Sourced library only; contains zero privileged (`sudo`) mutations.
# shellcheck disable=SC2034,SC2154

CORE_BASE_PACKAGES=()
SUITE_LITE_PACKAGES=()
SUITE_STANDARD_PACKAGES=()
SUITE_FULL_PACKAGES=()
ALL_PLANNED_PACKAGES=()
PACKAGES_TO_INSTALL=()
PACKAGES_SKIPPED_NOTES=()

load_packages_manifest() {
    local manifest="${root}/packages.txt"
    [[ -f "${manifest}" ]] || fail "Missing ${manifest}"

    CORE_BASE_PACKAGES=()
    SUITE_LITE_PACKAGES=()
    SUITE_STANDARD_PACKAGES=()
    SUITE_FULL_PACKAGES=()

    local line bare grp pkg
    while IFS= read -r line || [[ -n "${line}" ]]; do
        if [[ "${line}" =~ ^[[:space:]]*#[[:space:]]*bootstrap[[:space:]]+(lite|standard|full)[[:space:]]+([a-zA-Z0-9_+][a-zA-Z0-9@._+-]*)([[:space:]]|$) ]]; then
            grp="${BASH_REMATCH[1]}"
            pkg="${BASH_REMATCH[2]}"
            case "${grp}" in
                lite) append_unique_to_array SUITE_LITE_PACKAGES "${pkg}" ;;
                standard) append_unique_to_array SUITE_STANDARD_PACKAGES "${pkg}" ;;
                full) append_unique_to_array SUITE_FULL_PACKAGES "${pkg}" ;;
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
    (( ${#SUITE_LITE_PACKAGES[@]} > 0 )) || SUITE_LITE_PACKAGES=(
        greetd zram-generator ufw power-profiles-daemon upower bluez-utils
        nautilus loupe file-roller
    )
    (( ${#SUITE_STANDARD_PACKAGES[@]} > 0 )) || SUITE_STANDARD_PACKAGES=(
        firefox evince ffmpeg fish yazi neovim zed btop nvtop fd fzf lazygit git base-devel
        tesseract tesseract-data-eng tesseract-data-chi_sim pacman-contrib lm_sensors cups cups-pdf gamemode mangohud
    )
    (( ${#SUITE_FULL_PACKAGES[@]} > 0 )) || SUITE_FULL_PACKAGES=(
        docker podman libvirt qemu-desktop dnsmasq virt-manager flatpak
        steam lutris wine-staging lib32-gamemode lib32-mangohud scx-scheds
        snapper smartmontools fwupd wireguard-tools obs-studio gimp libreoffice-fresh
    )
}

build_package_plan() {
    load_packages_manifest
    ALL_PLANNED_PACKAGES=()
    PACKAGES_TO_INSTALL=()
    PACKAGES_SKIPPED_NOTES=()

    append_unique_to_array ALL_PLANNED_PACKAGES "${CORE_BASE_PACKAGES[@]}"
    append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_LITE_PACKAGES[@]}"
    if [[ -n "${CPU_UCODE_PKG}" ]]; then
        append_unique_to_array ALL_PLANNED_PACKAGES "${CPU_UCODE_PKG}"
    fi
    append_unique_to_array ALL_PLANNED_PACKAGES "${HW_GPU_PACKAGES[@]+"${HW_GPU_PACKAGES[@]}"}"
    append_unique_to_array ALL_PLANNED_PACKAGES "${HW_PERIPHERAL_PACKAGES[@]+"${HW_PERIPHERAL_PACKAGES[@]}"}"

    case "${profile}" in
        lite)
            ;;
        standard)
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_STANDARD_PACKAGES[@]}"
            ;;
        full)
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_STANDARD_PACKAGES[@]}"
            append_unique_to_array ALL_PLANNED_PACKAGES "${SUITE_FULL_PACKAGES[@]}"
            ;;
    esac

    local pkg
    for pkg in "${ALL_PLANNED_PACKAGES[@]}"; do
        if "${HAS_PACMAN}"; then
            # Handle alternative PPD providers (`tuned-ppd`, `tlp-pd`), `wine` vs `wine-staging`,
            # and `podman-docker` vs `docker` gracefully so Arch derivatives never abort under `--noconfirm`.
            if [[ "${pkg}" == "power-profiles-daemon" ]] && { pacman -Q -- tuned-ppd >/dev/null 2>&1 || pacman -Q -- tlp-pd >/dev/null 2>&1; }; then
                PACKAGES_SKIPPED_NOTES+=("power-profiles-daemon (already provided by installed tuned-ppd/tlp-pd)")
                continue
            fi
            if "${confirmed}" && [[ "${pkg}" == "wine-staging" ]] \
                && pacman -Q -- wine >/dev/null 2>&1 && ! pacman -Q -- wine-staging >/dev/null 2>&1; then
                PACKAGES_SKIPPED_NOTES+=("wine-staging (regular wine already installed; kept to avoid non-interactive conflict)")
                continue
            fi
            if "${confirmed}" && [[ "${pkg}" == "docker" ]] \
                && pacman -Q -- podman-docker >/dev/null 2>&1 && ! pacman -Q -- docker >/dev/null 2>&1; then
                PACKAGES_SKIPPED_NOTES+=("docker (podman-docker already installed; kept to avoid non-interactive conflict)")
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
# Section 3 · Config Template Renderers & Atomic User File Writer
# ------------------------------------------------------------------------------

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

atomic_write_user_file() (
    local dest="$1"
    local content="$2"
    local parent tmp_file
    parent="$(dirname -- "${dest}")"
    if [[ "${dest}" != "${state_dir}/bootstrap-profile.json" ]] &&
        ! install_parent_is_safe "${config_home}" "${parent}"; then
        printf '  %s %s\n' "$(msg_tr 'Skipping unsafe optional path' '跳过无法安全写入的可选路径')" "${dest}" >&2
        return 0
    fi
    mkdir -p -- "${parent}"
    [[ ! -L "${dest}" && ! -L "${parent}" ]] || fail "Unsafe user configuration path: ${dest}"
    tmp_file="$(mktemp -- "${parent}/.tmp-niridesk.XXXXXXXX")"
    trap 'rm -f -- "${tmp_file}"' EXIT
    if ! printf '%s\n' "${content}" > "${tmp_file}"; then
        rm -f -- "${tmp_file}"
        fail "Cannot stage ${dest}"
    fi
    if [[ "${dest}" == "${state_dir}/bootstrap-profile.json" ]]; then
        # This generated profile is the only replaceable user file.
        if [[ -f "${dest}" ]]; then
            cp -aT -- "${dest}" "${BOOTSTRAP_WORK}/profile.previous"
            mv -Tf -- "${BOOTSTRAP_WORK}/profile.previous" "${state_dir}/bootstrap-profile.previous.json"
        fi
        mv -Tf -- "${tmp_file}" "${dest}"
    else
        # A dotfile may have appeared since the plan. Never replace it.
        ln -T -- "${tmp_file}" "${dest}" || { rm -f -- "${tmp_file}"; fail "Cannot create ${dest}"; }
        rm -f -- "${tmp_file}"
    fi
)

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
    local profile_note="${profile}"
    if [[ -n "${profile_alias_from:-}" ]]; then
        profile_note="${profile} (mapped from legacy \"${profile_alias_from}\")"
    fi
    printf '  Profile:       %s (no_greeter=%s, no_reboot=%s, dry_run=%s)\n' "${profile_note}" "${no_greeter}" "${no_reboot}" "${dry_run}"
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
    if [[ "${profile}" == "full" ]] && ! "${MULTILIB_CURRENTLY_ENABLED}"; then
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
    printf '  User Audio Guard: %s/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf (create if absent)\n' "${config_home}"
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
    printf '  [install 0755] /usr/local/bin/niridesk-scheduler <- target/release/niridesk-scheduler (root:root, no setuid)\n'
    printf '  [install 0755] /usr/local/bin/niridesk-admin <- target/release/niridesk-admin (root:root, no setuid)\n'
    if "${no_greeter}"; then
        printf '  [keep]         Current login configuration (use --enable-greeter to select greetd)\n'
    else
        printf '  [install 0755] /usr/local/bin/niridesk-greeter <- target/release/niridesk-greeter\n'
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

    if [[ "${profile}" == "standard" || "${profile}" == "full" ]]; then
        printf '  Services:      NetworkManager.service, power-profiles-daemon.service, fstrim.timer, systemd-oomd.service, cups.socket (if installed)\n'
    else
        printf '  Services:      NetworkManager.service, power-profiles-daemon.service, fstrim.timer, systemd-oomd.service\n'
    fi
    if "${enable_firewall}"; then
        printf '  %s\n' "$(msg_tr 'UFW activation requires a local session without SSH, conflicting rules or exposed TCP listeners.' '仅本机会话、未启用 SSH、无冲突规则与对外 TCP 监听时尝试启用 UFW。')"
    else
        printf '  %s\n' "$(msg_tr 'Existing firewall settings will be preserved.' '保留现有防火墙设置。')"
    fi
    if "${HAS_BLUETOOTH}"; then
        printf '  Bluetooth:     will enable bluetooth.service (and set Experimental = true in /etc/bluetooth/main.conf with backup)\n'
    else
        printf '  Bluetooth:     no Bluetooth adapter detected (skipping bluetooth.service)\n'
    fi
    if "${no_greeter}"; then
        printf '  Display Mgr:   skipped (--no-greeter)\n'
    else
        printf '  Display Mgr:   back up the current display-manager.service alias and select greetd for next boot\n'
    fi
}
