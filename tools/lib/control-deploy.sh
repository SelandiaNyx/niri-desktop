#!/usr/bin/env bash
# Unit renderers, package inspection, completion installer, build/link,
# and user-config deployment helpers sourced by `control.sh`.
#
# Responsibility:
#   - Renders `niridesk-shell.service` and `10-gpu-render-guard.conf` safely (immune to Bash 5.3
#     `patsub_replacement`), stages snapshots, inspects official packages, prints read-only
#     `sudo` cleanup & system cutover guidance, builds/links binaries, and deploys XDG configs.
# Boundaries:
#   - Sourced library only; safe to source in `check.sh` hostile-path renderer tests.
# shellcheck disable=SC2034,SC2154

render_shell_service() {
    local tpl exec_path quoted_exec
    tpl="$(<"${root}/systemd/niridesk-shell.service.in")"
    exec_path="${bin_home}/niridesk-shell"
    quoted_exec="$(systemd_escape_dq "${exec_path}")"
    # systemd rejects special characters (e.g. `'`, `&`, `$`, `\`, `%`) directly in ExecStart argv[0];
    # delegate via `/usr/bin/env --` whenever exec_path contains anything outside safe path chars.
    if [[ "${exec_path}" =~ [^A-Za-z0-9._/@:+-] ]]; then
        quoted_exec="/usr/bin/env -- ${quoted_exec}"
    fi
    replace_literal "${tpl}" '@BIN_DIR@/niridesk-shell' "${quoted_exec}"
    printf '\n'
}

render_gpu_guard_dropin() {
    local tpl quoted_guard
    tpl="$(<"${root}/systemd/niri.service.d/10-gpu-render-guard.conf.in")"
    quoted_guard="$(systemd_escape_dq "${root}/tools/niri-render-guard.sh")"
    replace_literal "${tpl}" '@RENDERGUARD@' "${quoted_guard}"
    printf '\n'
}


REQUIRED_PACKAGES=()
MISSING_PACKAGES=()

inspect_packages() {
    REQUIRED_PACKAGES=()
    MISSING_PACKAGES=()
    [[ -f "${root}/packages.txt" ]] || fail "Missing ${root}/packages.txt"
    declare -A seen=()
    local line pkg
    while IFS= read -r line || [[ -n "${line}" ]]; do
        pkg="${line%%#*}"
        pkg="${pkg//[[:space:]]/}"
        [[ -n "${pkg}" ]] || continue
        [[ "${pkg}" =~ ^[a-zA-Z0-9_+][a-zA-Z0-9@._+-]*$ ]] || fail "Invalid package entry in packages.txt: ${pkg}"
        if [[ -z "${seen[${pkg}]+present}" ]]; then
            seen["${pkg}"]=1
            REQUIRED_PACKAGES+=("${pkg}")
            if command -v pacman >/dev/null 2>&1; then
                if ! pacman -Q -- "${pkg}" >/dev/null 2>&1; then
                    MISSING_PACKAGES+=("${pkg}")
                fi
            fi
        fi
    done < "${root}/packages.txt"
}

print_sudo_cleanup() {
    if ! command -v pacman >/dev/null 2>&1; then
        printf '%s\n' "$(msg_tr 'pacman not found; skipping obsolete package scan.' '未检测到 pacman，跳过旧包扫描。')"
        return 0
    fi

    local helper="${root}/tools/system_optimize.sh"
    [[ -x "${helper}" ]] || fail "Missing executable helper: ${helper}"

    local cleanup_raw=""
    if ! cleanup_raw="$("${helper}" --porcelain-cleanup 2>/dev/null)"; then
        printf '  [warn] %s\n' "$(msg_tr 'Obsolete package scan failed; run ./tools/system_optimize.sh --dry-run' '旧包扫描失败；请手动运行 ./tools/system_optimize.sh --dry-run')"
        return 0
    fi

    local removable=()
    local retained_notes=()
    local fallback_notes=()
    local kind col1 col2
    while IFS=$'\t' read -r kind col1 col2; do
        case "${kind}" in
            REMOVE)
                [[ -n "${col1}" ]] && removable+=("${col1}")
                ;;
            RETAIN)
                [[ -n "${col1}" ]] && retained_notes+=("${col1} (required by: ${col2})")
                ;;
            FALLBACK)
                [[ -n "${col1}" ]] && fallback_notes+=("${col1}")
                ;;
        esac
    done <<< "${cleanup_raw}"

    printf '%s\n' "$(msg_tr '==> Obsolete Legacy Package Cleanup Guide (no sudo executed):' '==> 旧版组件清理指引（不会自动执行 sudo）：')"
    if (( ${#removable[@]} > 0 )); then
        printf '  sudo pacman -R -- %s\n' "${removable[*]}"
    else
        printf '  %s\n' "$(msg_tr 'No removable obsolete shell packages are currently installed.' '当前未安装需要清理的旧版桌面组件包。')"
    fi
    if (( ${#retained_notes[@]} > 0 )); then
        local note
        for note in "${retained_notes[@]}"; do
            printf '  [retained] %s\n' "${note}"
        done
    fi
    if (( ${#fallback_notes[@]} > 0 )); then
        local fb
        for fb in "${fallback_notes[@]}"; do
            printf '  [fallback] %s — %s\n' "${fb}" "$(msg_tr 'kept as emergency lock fallback for niridesk-ctl (remove manually only after verifying niridesk-lock)' '保留为 niridesk-ctl 应急锁屏回退（确认 niridesk-lock 可用后再手动移除）')"
        done
    fi
}

print_system_cutover() {
    printf '%s\n' "$(msg_tr '==> Optional System-Level Cutover Status (read-only; never runs sudo):' '==> 可选系统级部署状态（只读检查，绝不自动执行 sudo）：')"
    # Helpers are installed by the transactional system installer or an
    # Arch package. Never suggest copying a user-supplied executable as root.
    local helper helpers_current=true
    for helper in "${SYSTEM_HELPERS[@]}"; do
        system_helper_status "${helper}" "/usr/local/bin/${helper}" "/usr/bin/${helper}" ||
            helpers_current=false
    done
    local entries=(
        "/usr/local/bin/niridesk-greeter|${root}/target/release/niridesk-greeter|0755|greeter-bin"
        "/etc/udev/rules.d/65-niridesk-rgb.rules|${root}/systemd/udev/65-niridesk-rgb.rules|0644|udev-rgb"
        "/etc/greetd/config.toml|${root}/systemd/greetd/config.toml|0644|greetd-cfg"
        "/etc/greetd/niri-greeter.kdl|${root}/systemd/greetd/niri-greeter.kdl|0644|greetd-kdl"
        "/etc/pam.d/greetd-greeter|${root}/systemd/greetd/pam-greetd-greeter|0644|greetd-pam"
        "/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf|${root}/systemd/system/snapper-cleanup-retry.conf|0644|snapper-dropin"
        "/etc/tmpfiles.d/99-niridesk-thp-madvise.conf|${root}/systemd/tmpfiles/99-niridesk-thp-madvise.conf|0644|thp-tmpfiles"
    )

    local manual_cmds=()
    local needs_udev_reload=false
    local needs_systemd_reload=false
    local needs_greetd_enable=false
    local needs_tmpfiles_apply=false
    local entry dest src mode tag rest quoted_src quoted_dest
    for entry in "${entries[@]}"; do
        dest="${entry%%|*}"
        rest="${entry#*|}"
        src="${rest%%|*}"
        rest="${rest#*|}"
        mode="${rest%%|*}"
        tag="${rest#*|}"

        printf -v quoted_src '%q' "${src}"
        printf -v quoted_dest '%q' "${dest}"

        if [[ ! -e "${dest}" && ! -L "${dest}" ]]; then
            printf '  [not installed] %s (template: %s)\n' "${dest}" "${src#"${root}/"}"
            manual_cmds+=("sudo install -Dm${mode} ${quoted_src} ${quoted_dest}")
            case "${tag}" in
                udev-rgb) needs_udev_reload=true ;;
                snapper-dropin) needs_systemd_reload=true ;;
                greetd-cfg|greetd-kdl) needs_greetd_enable=true ;;
                thp-tmpfiles) needs_tmpfiles_apply=true ;;
            esac
        elif [[ -r "${dest}" ]]; then
            if [[ -r "${src}" ]]; then
                if cmp -s -- "${src}" "${dest}"; then
                    printf '  [ok] %s (matches repo)\n' "${dest}"
                else
                    printf '  [differs] %s (differs from %s)\n' "${dest}" "${src#"${root}/"}"
                    manual_cmds+=("sudo install -Dm${mode} ${quoted_src} ${quoted_dest}")
                    case "${tag}" in
                        udev-rgb) needs_udev_reload=true ;;
                        snapper-dropin) needs_systemd_reload=true ;;
                        greetd-cfg|greetd-kdl) needs_greetd_enable=true ;;
                        thp-tmpfiles) needs_tmpfiles_apply=true ;;
                    esac
                fi
            else
                printf '  [installed] %s (source not built yet: %s)\n' "${dest}" "${src#"${root}/"}"
            fi
        else
            printf '  [installed] %s (present; unreadable without root)\n' "${dest}"
        fi
    done

    if (( ${#manual_cmds[@]} > 0 )); then
        printf '%s\n' "$(msg_tr '  [guide] Manual sudo cutover commands (review before running):' '  [指引] 可按需手动执行的系统级安装命令（不会自动执行）：')"
        local cmd
        for cmd in "${manual_cmds[@]}"; do
            printf '    %s\n' "${cmd}"
        done
        if "${needs_udev_reload}"; then
            printf '    sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=hidraw --subsystem-match=usb\n'
        fi
        if "${needs_systemd_reload}"; then
            printf '    sudo systemctl daemon-reload\n'
        fi
        if "${needs_tmpfiles_apply}"; then
            printf '    sudo systemd-tmpfiles --create /etc/tmpfiles.d/99-niridesk-thp-madvise.conf\n'
        fi
        if "${needs_greetd_enable}"; then
            printf '    # Optional (switch display manager to greetd + niridesk-greeter): sudo systemctl enable greetd.service\n'
        fi
    elif "${helpers_current}"; then
        printf '  %s\n' "$(msg_tr 'All optional system-level cutover files are deployed and up to date.' '所有可选系统级文件均已部署且与仓库一致。')"
    fi

    # Additional bootstrap/Studio-managed system tunables (read-only status; never overwritten blindly).
    printf '%s\n' "$(msg_tr '  [info] Additional Studio/bootstrap system drop-ins (read-only):' '  [信息] Studio / bootstrap 管理的扩展系统 drop-in（只读）：')"
    if [[ -e /etc/systemd/zram-generator.conf.d/50-niridesk.conf ]]; then
        printf '  [ok] /etc/systemd/zram-generator.conf.d/50-niridesk.conf (Studio isolated ZRAM drop-in present)\n'
    elif [[ -e /etc/systemd/zram-generator.conf ]]; then
        printf '  [legacy] /etc/systemd/zram-generator.conf present (consider migrating to /etc/systemd/zram-generator.conf.d/50-niridesk.conf via Studio)\n'
    else
        printf '  [not configured] /etc/systemd/zram-generator.conf.d/50-niridesk.conf (configure in Studio -> Storage & Services or ./bootstrap.sh)\n'
    fi

    if [[ -f /usr/lib/security/pam_gnome_keyring.so ]]; then
        if [[ -r /etc/pam.d/greetd ]]; then
            if grep -Eq '^[[:space:]]*-?auth[[:space:]].*pam_gnome_keyring\.so' /etc/pam.d/greetd \
                && grep -Eq '^[[:space:]]*-?session[[:space:]].*pam_gnome_keyring\.so.*auto_start' /etc/pam.d/greetd; then
                printf '  [ok] /etc/pam.d/greetd (GNOME Keyring PAM login auto-unlock configured)\n'
            else
                printf '  [not configured] /etc/pam.d/greetd missing pam_gnome_keyring.so auth/session (configure in Studio -> Packages & Security or ./bootstrap.sh)\n'
            fi
        fi
        if [[ -r /etc/pam.d/passwd ]]; then
            if grep -Eq '^[[:space:]]*-?password[[:space:]].*pam_gnome_keyring\.so' /etc/pam.d/passwd; then
                printf '  [ok] /etc/pam.d/passwd (GNOME Keyring password sync configured)\n'
            else
                printf '  [not configured] /etc/pam.d/passwd missing pam_gnome_keyring.so password sync (configure in Studio -> Packages & Security or ./bootstrap.sh)\n'
            fi
        fi
    else
        printf '  [info] /usr/lib/security/pam_gnome_keyring.so not installed (skipping Keyring PAM check)\n'
    fi

    if [[ -e /etc/sysctl.d/99-niridesk-studio.conf ]]; then
        printf '  [ok] /etc/sysctl.d/99-niridesk-studio.conf (Studio VM/gaming sysctl drop-in present)\n'
    else
        printf '  [not configured] /etc/sysctl.d/99-niridesk-studio.conf (configure in Studio -> Performance & Gaming or ./bootstrap.sh)\n'
    fi

    if [[ -r /etc/bluetooth/main.conf ]]; then
        if grep -Eq '^[[:space:]]*Experimental[[:space:]]*=[[:space:]]*true' /etc/bluetooth/main.conf; then
            printf '  [ok] /etc/bluetooth/main.conf (Experimental = true enabled for Bluetooth GATT battery reporting)\n'
        else
            printf '  [info] /etc/bluetooth/main.conf (Experimental = true not active; enable in Studio -> Network & Remote -> Bluetooth if desired)\n'
        fi
    else
        printf '  [info] /etc/bluetooth/main.conf (not present or unreadable)\n'
    fi
}

# System helpers are verified after the workspace build, never linked to
# a user's PATH or included in the user deployment manifest.
SYSTEM_HELPERS=(niridesk-scheduler niridesk-admin niridesk-accounts)
BINARIES=(niridesk-shell niridesk-studio niridesk-ctl niridesk-lock niridesk-wallpaperd niridesk-stage niridesk-greeter niridesk-capture niridesk-rgb)

reload_user_systemd() {
    if "${dry_run}"; then
        printf '[dry-run] systemctl --user daemon-reload\n'
        return 0
    fi
    if command -v systemctl >/dev/null 2>&1; then
        if run_with_timeout 10 systemctl --user daemon-reload >/dev/null 2>&1; then
            printf '%s\n' "$(msg_tr '==> Reloaded systemd --user daemon.' '==> 已重载 systemd --user 守护进程。')"
        else
            printf '%s\n' "$(msg_tr 'Note: systemd --user bus unavailable in current environment; run "systemctl --user daemon-reload" inside your desktop session.' '提示：当前环境未连接用户态 systemd 总线；进入桌面会话后可执行 "systemctl --user daemon-reload"。')"
        fi
    fi
}

stage_shell_completions() {
    local ctl="$1" name key output
    for name in bash fish zsh; do
        case "${name}" in
            bash|zsh) key="@data/${name}" ;;
            fish) key=fish/completions/niridesk-ctl.fish ;;
        esac
        output="${deployment_work}/completion-${name}"
        # Optional completions must never truncate an existing shell startup file.
        if (ulimit -f 1024 && run_with_timeout 10 "${ctl}" completions "${name}" > "${output}") &&
            [[ -s "${output}" ]]; then
            chmod 0644 -- "${output}"
            deployment_plan_item "${key}" "${output}"
        else
            printf '  %s %s\n' "$(msg_tr 'Could not generate completion for' '无法生成以下终端的补全文件')" "${name}" >&2
        fi
    done
}

deploy_user_files() {
    deployment_load
    if [[ "${action}" != build ]]; then
        validate_deployed_configs
    fi
    if ! "${dry_run}"; then
        deployment_begin
    fi
    build_and_link_binaries
    if [[ "${action}" != build ]]; then
        deploy_configs
    fi
    if ! "${dry_run}"; then
        deployment_commit
    fi
}

build_and_link_binaries() {
    # Keep cargo, status, symlink targets and the root-owned bootstrap
    # helpers on the same output tree, even with a global Cargo target-dir.
    local cargo_args=(build --workspace --release --locked --target-dir "${root}/target")
    local b src_bin
    if "${offline_mode}"; then
        cargo_args+=(--offline)
    fi
    if "${dry_run}"; then
        printf '[dry-run] (cd %q && cargo' "${root}"
        printf ' %q' "${cargo_args[@]}"
        printf ')\n'
        for b in "${BINARIES[@]}"; do
            printf '[dry-run] link %s/%s -> %s/target/release/%s\n' "${bin_home}" "${b}" "${root}" "${b}"
        done
        printf '[dry-run] install bash, fish and zsh completions\n'
        return 0
    fi

    printf '%s\n' "$(msg_tr '==> Building native Rust release binaries...' '==> 正在编译原生 Rust 工作区...')"
    if ! "${offline_mode}" && (cd -- "${root}" && run_with_timeout 30 cargo metadata --offline --locked --format-version 1 >/dev/null 2>&1); then
        cargo_args+=(--offline)
    fi
    (cd -- "${root}" && run_with_timeout 7200 cargo "${cargo_args[@]}")

    for b in "${BINARIES[@]}" "${SYSTEM_HELPERS[@]}"; do
        src_bin="${root}/target/release/${b}"
        [[ -f "${src_bin}" && -s "${src_bin}" && -x "${src_bin}" && ! -L "${src_bin}" ]] || fail "Missing or unsafe release binary: ${src_bin}"
    done
    for b in "${BINARIES[@]}"; do
        deployment_stage_link "@bin/${b}"
    done
    stage_shell_completions "${root}/target/release/niridesk-ctl"
}

validate_deployed_configs() {
    if ! command -v niri >/dev/null 2>&1; then
        "${dry_run}" && return 0
        fail "$(msg_tr 'Niri is required for configuration validation.' '需要安装 Niri 才能校验配置。')"
    fi
    run_with_timeout 10 niri validate -c "${root}/niri/config.kdl"
    run_with_timeout 10 niri validate -c "${root}/niri/preview.kdl"
}

stage_render_guard() {
    local guard="${root}/tools/niri-render-guard.sh" conf="${root}/niri/conf"
    local staged="${deployment_work}/guard" f
    [[ -x "${guard}" ]] || return 0
    if "${dry_run}"; then
        run_with_timeout 10 "${guard}" --dry-run --config "${conf}/render-guard.kdl"
        return 0
    fi
    if ! deployment_parent_is_safe @guard; then
        printf '  %s %s\n' "$(msg_tr 'Keeping the existing render guard' '保留原渲染守护配置')" "${conf}" >&2
        return 0
    fi
    # Render in a private sibling tree. A helper may also migrate the old local.kdl
    # marker. Do not let a failed build/validation rewrite the active checkout.
    if [[ -L "${conf}/render-guard.kdl" ]]; then
        printf '  %s %s\n' "$(msg_tr 'Keeping symlink' '保留符号链接')" "${conf}/render-guard.kdl" >&2
        return 0
    fi
    mkdir -m 0700 -- "${staged}"
    for f in render-guard.kdl xe-vrr-matches.conf; do
        if [[ -f "${conf}/${f}" && ! -L "${conf}/${f}" ]]; then
            cp -aT -- "${conf}/${f}" "${staged}/${f}"
        fi
    done
    if run_with_timeout 10 "${guard}" --config "${staged}/render-guard.kdl" &&
        [[ -s "${staged}/render-guard.kdl" && ! -L "${staged}/render-guard.kdl" ]] &&
        run_with_timeout 10 niri validate -c "${staged}/render-guard.kdl"; then
        deployment_plan_item @guard "${staged}/render-guard.kdl"
    else
        printf '  %s\n' "$(msg_tr 'Keeping the existing render guard.' '保留原渲染守护配置。')" >&2
    fi
}

deploy_configs() {
    stage_render_guard
    local key
    for key in niri systemd/user/niridesk-niri.target xdg-desktop-portal/niri-portals.conf xdg-desktop-portal-wlr/config; do
        if "${dry_run}"; then
            printf '[dry-run] link %s -> %s\n' "${deployment_dest[${key}]}" "${deployment_link[${key}]}"
        else
            deployment_stage_link "${key}"
        fi
    done
    if "${dry_run}"; then
        printf '[dry-run] render systemd user service and GPU drop-in\n'
        return 0
    fi
    render_shell_service > "${deployment_work}/shell.service"
    render_gpu_guard_dropin > "${deployment_work}/guard.conf"
    chmod 0644 -- "${deployment_work}/shell.service" "${deployment_work}/guard.conf"
    deployment_plan_item systemd/user/niridesk-shell.service "${deployment_work}/shell.service"
    deployment_plan_item systemd/user/niri.service.d/10-gpu-render-guard.conf "${deployment_work}/guard.conf"

    # Legacy service files and *.wants symlinks have no ownership record. The
    # session launcher already retires old runtime units. Keep administrator edits.
    for key in niridesk@.service niridesk-lock@.service swaync.service.d/10-niridesk.conf \
        niridesk@wallpaper.service.d/10-audio-order.conf; do
        if [[ -e "${config_home}/systemd/user/${key}" || -L "${config_home}/systemd/user/${key}" ]]; then
            printf '  %s %s\n' "$(msg_tr 'Keeping untracked legacy unit' '保留未登记的旧单元')" "${key}" >&2
        fi
    done
}
