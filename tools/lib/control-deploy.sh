#!/usr/bin/env bash
# Unit renderers, backup manifest helpers, package inspection, completion installer, build/link,
# and user-config deployment helpers sourced by `control.sh`.
#
# Responsibility:
#   - Renders `niridesk-shell.service` and `10-gpu-render-guard.conf` safely (immune to Bash 5.3
#     `patsub_replacement`), records rollback backups, inspects official packages, prints read-only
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


record_original_backup() {
    local rel_key="$1"
    local backup_path="$2"
    mkdir -p -- "${state_dir}"
    if [[ -f "${originals_manifest}" ]]; then
        if LC_ALL=C awk -F'\t' -v k="${rel_key}" '$1 == k { found=1 } END { exit(found ? 0 : 1) }' "${originals_manifest}"; then
            return 0
        fi
    fi
    printf '%s\t%s\n' "${rel_key}" "${backup_path}" >> "${originals_manifest}"
}

lookup_original_backup() {
    local rel_key="$1"
    if [[ -f "${originals_manifest}" ]]; then
        LC_ALL=C awk -F'\t' -v k="${rel_key}" '$1 == k { print $2; exit }' "${originals_manifest}"
    fi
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
    local entries=(
        "/usr/local/bin/niridesk-scheduler|${root}/target/release/niridesk-scheduler|0755|scheduler-bin"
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
    else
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

# User symlinks only. The priority helper is installed separately as a
# root-owned executable and intentionally never resolved through this directory.
BINARIES=(niridesk-shell niridesk-studio niridesk-ctl niridesk-lock niridesk-wallpaperd niridesk-stage niridesk-greeter niridesk-capture niridesk-rgb)

install_shell_completions() {
    local ctl_bin="$1"
    if [[ ! -x "${ctl_bin}" ]]; then
        printf '  [skip] shell completions (binary missing or not executable: %s)\n' "${ctl_bin}"
        return 0
    fi

    local spec shell_name dst tmp_comp
    for spec in \
        "bash:${data_home}/bash-completion/completions/niridesk-ctl" \
        "fish:${config_home}/fish/completions/niridesk-ctl.fish" \
        "zsh:${data_home}/zsh/site-functions/_niridesk-ctl"; do
        shell_name="${spec%%:*}"
        dst="${spec#*:}"
        tmp_comp="$(mktemp)"
        if "${ctl_bin}" completions "${shell_name}" > "${tmp_comp}" && [[ -s "${tmp_comp}" ]]; then
            install -Dm0644 -- "${tmp_comp}" "${dst}"
            printf '  installed %s completion -> %s\n' "${shell_name}" "${dst}"
        else
            printf '  [skip] failed generating %s completion via %s\n' "${shell_name}" "${ctl_bin}" >&2
        fi
        rm -f -- "${tmp_comp}"
    done
}

build_and_link_binaries() {
    local cargo_args=(build --workspace --release)
    if "${offline_mode}"; then
        cargo_args+=(--offline)
    fi

    if "${dry_run}"; then
        printf '[dry-run] (cd %q && cargo %s)\n' "${root}" "${cargo_args[*]}"
        local b
        for b in "${BINARIES[@]}"; do
            printf '[dry-run] link %s/%s -> %s/target/release/%s\n' "${bin_home}" "${b}" "${root}" "${b}"
        done
        printf '[dry-run] install bash completion -> %s/bash-completion/completions/niridesk-ctl\n' "${data_home}"
        printf '[dry-run] install fish completion -> %s/fish/completions/niridesk-ctl.fish\n' "${config_home}"
        printf '[dry-run] install zsh completion -> %s/zsh/site-functions/_niridesk-ctl\n' "${data_home}"
        return 0
    fi

    printf '%s\n' "$(msg_tr '==> Building native Rust release binaries...' '==> 正在编译原生 Rust release 工作区...')"
    if ! "${offline_mode}" && ( cd -- "${root}" && cargo metadata --offline >/dev/null 2>&1 ); then
        cargo_args+=(--offline)
    fi
    ( cd -- "${root}" && cargo "${cargo_args[@]}" )

    mkdir -p -- "${bin_home}"
    local b src_bin dst_bin
    for b in "${BINARIES[@]}"; do
        src_bin="${root}/target/release/${b}"
        [[ -x "${src_bin}" ]] || fail "Expected release binary missing: ${src_bin}"
        dst_bin="${bin_home}/${b}"
        atomic_symlink "${src_bin}" "${dst_bin}"
        printf '  linked %s -> %s\n' "${dst_bin}" "${src_bin}"
    done

    install_shell_completions "${root}/target/release/niridesk-ctl"
}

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

deploy_configs() {
    # Machine-local configs (`niri/monitor.kdl`, `niri/conf/display-settings.kdl`, `niri/conf/render-guard.kdl`)
    # are git-ignored and intentionally preserved intact when present. `niri-render-guard.sh` safely
    # initializes `conf/render-guard.kdl` if absent and only edits its own marker block.
    if [[ -x "${root}/tools/niri-render-guard.sh" ]]; then
        if "${dry_run}"; then
            run_with_timeout 10 "${root}/tools/niri-render-guard.sh" --dry-run --config "${root}/niri/conf/render-guard.kdl"
        else
            run_with_timeout 10 "${root}/tools/niri-render-guard.sh" --config "${root}/niri/conf/render-guard.kdl"
        fi
    fi

    if command -v niri >/dev/null 2>&1; then
        run_with_timeout 10 niri validate -c "${root}/niri/config.kdl"
        run_with_timeout 10 niri validate -c "${root}/niri/preview.kdl"
    fi

    local ts backup_root
    ts="$(date -u +%Y%m%dT%H%M%SZ)"
    backup_root="${state_dir}/backups/${ts}"

    local shell_unit_text guard_dropin_text
    shell_unit_text="$(render_shell_service)"
    guard_dropin_text="$(render_gpu_guard_dropin)"

    # Managed symlink pairs: rel_key | source_target
    local link_keys=(
        "niri"
        "systemd/user/niridesk-niri.target"
        "xdg-desktop-portal/niri-portals.conf"
        "xdg-desktop-portal-wlr/config"
    )
    local link_targets=(
        "${root}/niri"
        "${root}/systemd/niridesk-niri.target"
        "${root}/portals/niri-portals.conf"
        "${root}/portals/xdg-desktop-portal-wlr.conf"
    )

    local i rel dest expected backup_dest
    for i in "${!link_keys[@]}"; do
        rel="${link_keys[$i]}"
        expected="${link_targets[$i]}"
        dest="${config_home}/${rel}"
        if [[ -L "${dest}" ]] && [[ "$(readlink -- "${dest}")" == "${expected}" ]]; then
            printf '  up-to-date: %s\n' "${dest}"
            continue
        fi
        if "${dry_run}"; then
            printf '[dry-run] link %s -> %s\n' "${dest}" "${expected}"
            continue
        fi
        if [[ -e "${dest}" || -L "${dest}" ]]; then
            backup_dest="${backup_root}/${rel}"
            mkdir -p -- "$(dirname -- "${backup_dest}")"
            mv -f -- "${dest}" "${backup_dest}"
            record_original_backup "${rel}" "${backup_dest}"
            printf '  backed up %s -> %s\n' "${dest}" "${backup_dest}"
        fi
        atomic_symlink "${expected}" "${dest}"
        printf '  deployed %s -> %s\n' "${dest}" "${expected}"
    done

    # Managed generated unit files: rel_key | rendered_text
    local text_keys=(
        "systemd/user/niridesk-shell.service"
        "systemd/user/niri.service.d/10-gpu-render-guard.conf"
    )
    local text_payloads=(
        "${shell_unit_text}"
        "${guard_dropin_text}"
    )

    for i in "${!text_keys[@]}"; do
        rel="${text_keys[$i]}"
        expected="${text_payloads[$i]}"
        dest="${config_home}/${rel}"
        if [[ -f "${dest}" && -r "${dest}" && ! -L "${dest}" ]] && [[ "$(<"${dest}")" == "${expected}" ]]; then
            printf '  up-to-date: %s\n' "${dest}"
            continue
        fi
        if "${dry_run}"; then
            printf '[dry-run] write %s\n' "${dest}"
            continue
        fi
        if [[ -e "${dest}" || -L "${dest}" ]]; then
            if [[ -z "$(lookup_original_backup "${rel}")" ]]; then
                backup_dest="${backup_root}/${rel}"
                mkdir -p -- "$(dirname -- "${backup_dest}")"
                cp -a -- "${dest}" "${backup_dest}"
                record_original_backup "${rel}" "${backup_dest}"
            fi
        fi
        atomic_write_file "${dest}" "${expected}"
        printf '  wrote %s\n' "${dest}"
    done

    # Retire legacy pre-NiriDesk multi-daemon systemd unit files cleanly if present
    local obsolete_units=(
        "systemd/user/niridesk@.service"
        "systemd/user/niridesk-lock@.service"
        "systemd/user/swaync.service.d/10-niridesk.conf"
        "systemd/user/niridesk@wallpaper.service.d/10-audio-order.conf"
    )
    for rel in "${obsolete_units[@]}"; do
        dest="${config_home}/${rel}"
        local unit_base="${rel##*/}"
        if [[ -e "${dest}" || -L "${dest}" ]]; then
            if "${dry_run}"; then
                printf '[dry-run] retire legacy unit %s\n' "${dest}"
            else
                if command -v systemctl >/dev/null 2>&1; then
                    case "${unit_base}" in
                        *@*) ;;
                        *.service|*.target|*.timer)
                            run_with_timeout 10 systemctl --user disable --now "${unit_base}" >/dev/null 2>&1 || true
                            ;;
                    esac
                fi
                backup_dest="${backup_root}/retired/${rel}"
                mkdir -p -- "$(dirname -- "${backup_dest}")"
                mv -f -- "${dest}" "${backup_dest}"
                rmdir --ignore-fail-on-non-empty -- "$(dirname -- "${dest}")" 2>/dev/null || true
                printf '  retired legacy unit %s -> %s\n' "${dest}" "${backup_dest}"
            fi
        fi
        local wants_link
        local wants_globs=()
        case "${unit_base}" in
            *@*)
                local unit_pfx="${unit_base%%@*}@"
                local unit_sfx="${unit_base#*@}"
                wants_globs=("${config_home}/systemd/user"/*.wants/"${unit_pfx}"*"${unit_sfx}")
                ;;
            *.service|*.target|*.timer)
                wants_globs=("${config_home}/systemd/user"/*.wants/"${unit_base}")
                ;;
        esac
        for wants_link in "${wants_globs[@]}"; do
            [[ -L "${wants_link}" ]] || continue
            if "${dry_run}"; then
                printf '[dry-run] remove stale wants symlink %s\n' "${wants_link}"
            else
                rm -f -- "${wants_link}"
                rmdir --ignore-fail-on-non-empty -- "$(dirname -- "${wants_link}")" 2>/dev/null || true
            fi
        done
    done
}

