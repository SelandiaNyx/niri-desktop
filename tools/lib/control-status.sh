#!/usr/bin/env bash
# Binary staleness detector, unit status audit, `.pacnew`/`.pacsave` check, `status`, `uninstall`,
# and `clean-cache` subcommands sourced by `control.sh`.
#
# Responsibility:
#   - Implements read-only health/status diagnostics (`run_status`), safe reversible uninstall
#     (`run_uninstall`), and Cargo target cache cleanup (`run_clean_cache`, preserving release).
# Boundaries:
#   - Sourced library only; never invokes `sudo` or mutates `~/.local/state/niridesk/`.
# shellcheck disable=SC2154

is_release_binary_stale() {
    local bin_name="$1"
    local bin_path="$2"
    [[ -e "${bin_path}" ]] || return 1
    local probe_paths=("${root}/Cargo.toml")
    [[ -f "${root}/Cargo.lock" ]] && probe_paths+=("${root}/Cargo.lock")
    local c
    case "${bin_name}" in
        niridesk-ctl)
            for c in niridesk-ctl niridesk-design niridesk-ipc; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        niridesk-studio)
            for c in niridesk-studio niridesk-design niridesk-ipc niridesk-sys niridesk-wallpaperd niridesk-wayland niridesk-rgb; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        niridesk-lock|niridesk-shell)
            for c in "${bin_name}" niridesk-design niridesk-ipc niridesk-sys niridesk-wayland niridesk-wallpaperd; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        niridesk-wallpaperd)
            for c in niridesk-wallpaperd niridesk-design niridesk-wayland; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        niridesk-stage)
            for c in niridesk-stage niridesk-design niridesk-ipc niridesk-wayland; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        niridesk-greeter)
            for c in niridesk-greeter niridesk-lock niridesk-design niridesk-ipc niridesk-sys niridesk-wayland niridesk-wallpaperd; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        niridesk-capture)
            for c in niridesk-capture niridesk-design niridesk-wayland; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        niridesk-rgb)
            for c in niridesk-rgb niridesk-design; do
                [[ -d "${root}/crates/${c}" ]] && probe_paths+=("${root}/crates/${c}")
            done
            ;;
        *)
            [[ -d "${root}/crates" ]] && probe_paths+=("${root}/crates")
            ;;
    esac
    local newer_src=""
    newer_src="$(find "${probe_paths[@]}" -type f \( -name '*.rs' -o -name 'Cargo.toml' -o -name 'Cargo.lock' \) -newer "${bin_path}" -print -quit 2>/dev/null || true)"
    [[ -n "${newer_src}" ]]
}

check_rendered_unit_status() {
    local unit_path="$1"
    local rendered_text="$2"
    if [[ ! -e "${unit_path}" && ! -L "${unit_path}" ]]; then
        printf '  [missing] %s (run "./control.sh install")\n' "${unit_path}"
        healthy=1
    elif [[ -L "${unit_path}" ]]; then
        printf '  [drift] %s is a symlink (expected regular rendered unit; run "./control.sh update")\n' "${unit_path}"
        healthy=1
    elif [[ ! -r "${unit_path}" || "$(<"${unit_path}")" != "${rendered_text}" ]]; then
        printf '  [drift] %s differs from rendered template (run "./control.sh update")\n' "${unit_path}"
        healthy=1
    else
        printf '  [ok] %s\n' "${unit_path}"
    fi
}

# Read-only bounded /etc scan (max depth 4, zero sudo) matching Studio Home & Domain 10.
# `|| true` guards `set -euo pipefail` because unreadable root-only subdirs make `find` exit 1.
print_pac_residuals_status() {
    local pac_files=()
    local pac_entry=""
    if [[ -d /etc ]] && command -v find >/dev/null 2>&1; then
        while IFS= read -r -d '' pac_entry; do
            [[ -n "${pac_entry}" ]] && pac_files+=("${pac_entry}")
        done < <({ run_with_timeout 5 find /etc -maxdepth 4 \( -name '*.pacnew' -o -name '*.pacsave' \) -print0 2>/dev/null || true; } | LC_ALL=C sort -z)
    fi

    local pac_count="${#pac_files[@]}"
    if (( pac_count == 0 )); then
        printf '  [info] %s\n' "$(msg_tr \
            '/etc .pacnew/.pacsave audit: 0 pending residual files (max depth 4, read-only)' \
            '/etc .pacnew/.pacsave 巡检: 0 个待处理更新残留文件（深度上限 4 层，只读）')"
        return 0
    fi

    local preview=""
    local max_preview=3
    local idx
    for (( idx = 0; idx < pac_count && idx < max_preview; idx++ )); do
        if [[ -n "${preview}" ]]; then
            preview+=", "
        fi
        preview+="${pac_files[$idx]}"
    done
    if (( pac_count > max_preview )); then
        preview+=" ($(msg_tr "+$(( pac_count - max_preview )) more" "另有 $(( pac_count - max_preview )) 项"))"
    fi

    printf '  [info] %s %d %s (%s) — %s\n' \
        "$(msg_tr '/etc .pacnew/.pacsave audit:' '/etc .pacnew/.pacsave 巡检:')" \
        "${pac_count}" \
        "$(msg_tr 'pending residual(s)' '个待处理残留')" \
        "${preview}" \
        "$(msg_tr \
            'inspect/merge in NiriDesk Studio -> Configs & Audit (pacnew-resolver)' \
            '可在 NiriDesk Studio -> 配置管理与体检 (pacnew-resolver) 中对比处理')"
}

run_status() {
    local healthy=0
    printf '%s\n' "$(msg_tr '==> 1. Required Official Arch Packages' '==> 1. 必需 Arch 官方仓库依赖')"
    if ! "${skip_packages}"; then
        inspect_packages
        if ! command -v pacman >/dev/null 2>&1; then
            printf '  [warn] pacman not found\n'
            healthy=1
        elif (( ${#MISSING_PACKAGES[@]} > 0 )); then
            printf '  [missing] %s\n' "${MISSING_PACKAGES[*]}"
            printf '  [hint] sudo pacman -Syu --needed -- %s\n' "${MISSING_PACKAGES[*]}"
            healthy=1
        else
            printf '  [ok] %d/%d packages installed\n' "${#REQUIRED_PACKAGES[@]}" "${#REQUIRED_PACKAGES[@]}"
        fi
    else
        printf '  [skipped] --no-packages\n'
    fi

    printf '%s\n' "$(msg_tr '==> 2. Native Rust Binaries (~/.local/bin)' '==> 2. 原生 Rust 组件链接 (~/.local/bin)')"
    local b dst_bin expected_bin actual_target resolved_target
    for b in "${BINARIES[@]}"; do
        dst_bin="${bin_home}/${b}"
        expected_bin="${root}/target/release/${b}"
        if [[ -L "${dst_bin}" ]]; then
            actual_target="$(readlink -- "${dst_bin}")"
            resolved_target="$(readlink -f -- "${dst_bin}" 2>/dev/null || true)"
            if [[ ! -x "${dst_bin}" ]]; then
                printf '  [broken] %s -> %s (target missing or not executable; run "./control.sh build")\n' "${dst_bin}" "${actual_target}"
                healthy=1
            elif [[ "${actual_target}" != "${expected_bin}" && "${resolved_target}" != "${expected_bin}" ]]; then
                printf '  [drift] %s -> %s (expected symlink -> %s; run "./control.sh build")\n' "${dst_bin}" "${actual_target}" "${expected_bin}"
                healthy=1
            elif is_release_binary_stale "${b}" "${expected_bin}"; then
                printf '  [stale] %s -> %s (source newer than release binary; run "./control.sh build")\n' "${dst_bin}" "${expected_bin}"
            else
                printf '  [ok] %s -> %s\n' "${dst_bin}" "${expected_bin}"
            fi
        elif [[ -e "${dst_bin}" ]]; then
            printf '  [drift] %s is a regular file, not symlinked to %s (run "./control.sh build")\n' "${dst_bin}" "${expected_bin}"
            healthy=1
        else
            printf '  [missing] %s (run "./control.sh build" or "./control.sh install")\n' "${dst_bin}"
            healthy=1
        fi
    done

    printf '%s\n' "$(msg_tr '==> 3. Configuration & systemd User Units' '==> 3. 配置文件与 systemd 用户单元')"
    local check_links=(
        "${config_home}/niri|${root}/niri"
        "${config_home}/systemd/user/niridesk-niri.target|${root}/systemd/niridesk-niri.target"
        "${config_home}/xdg-desktop-portal/niri-portals.conf|${root}/portals/niri-portals.conf"
        "${config_home}/xdg-desktop-portal-wlr/config|${root}/portals/xdg-desktop-portal-wlr.conf"
    )
    local pair path target
    for pair in "${check_links[@]}"; do
        path="${pair%%|*}"
        target="${pair#*|}"
        if [[ -L "${path}" ]] && [[ "$(readlink -- "${path}")" == "${target}" ]]; then
            printf '  [ok] %s -> %s\n' "${path}" "${target}"
        elif [[ ! -e "${path}" && ! -L "${path}" ]]; then
            printf '  [missing] %s (expected symlink -> %s)\n' "${path}" "${target}"
            healthy=1
        else
            printf '  [drift] %s (expected symlink -> %s)\n' "${path}" "${target}"
            healthy=1
        fi
    done

    local shell_unit="${config_home}/systemd/user/niridesk-shell.service"
    local guard_unit="${config_home}/systemd/user/niri.service.d/10-gpu-render-guard.conf"
    check_rendered_unit_status "${shell_unit}" "$(render_shell_service)"
    check_rendered_unit_status "${guard_unit}" "$(render_gpu_guard_dropin)"

    printf '%s\n' "$(msg_tr '==> 4. Live Shell Service, XDG Portals & Optional Tools' '==> 4. 守护进程、XDG 桌面门户与可选工具状态')"
    local has_systemctl=false
    command -v systemctl >/dev/null 2>&1 && has_systemctl=true
    if "${has_systemctl}"; then
        local active_state main_pid mem_bytes rss_kib child_count
        active_state="$(run_with_timeout 5 systemctl --user show niridesk-shell.service -p ActiveState --value 2>/dev/null || printf 'unavailable')"
        if [[ "${active_state}" == "active" ]]; then
            main_pid="$(run_with_timeout 5 systemctl --user show niridesk-shell.service -p MainPID --value 2>/dev/null || printf '0')"
            rss_kib=""
            child_count="0"
            if [[ "${main_pid}" =~ ^[1-9][0-9]*$ ]] && [[ -r "/proc/${main_pid}/status" ]]; then
                rss_kib="$(LC_ALL=C awk '/^VmRSS:/{print $2; exit}' "/proc/${main_pid}/status" 2>/dev/null || true)"
                if command -v pgrep >/dev/null 2>&1; then
                    child_count="$( (pgrep -P "${main_pid}" 2>/dev/null || true) | wc -l)"
                    child_count="${child_count//[[:space:]]/}"
                fi
            fi
            if [[ "${rss_kib}" =~ ^[0-9]+$ ]]; then
                printf '  [ok] niridesk-shell.service: active (PID=%s, RSS=%s MiB, children=%s)\n' \
                    "${main_pid}" "$(( (rss_kib + 512) / 1024 ))" "${child_count}"
            else
                mem_bytes="$(run_with_timeout 5 systemctl --user show niridesk-shell.service -p MemoryCurrent --value 2>/dev/null || printf '')"
                printf '  [ok] niridesk-shell.service: active (PID=%s, cgroup_mem=%s)\n' "${main_pid}" "${mem_bytes:-unknown}"
            fi
        else
            printf '  [info] niridesk-shell.service: %s\n' "${active_state}"
        fi
    else
        printf '  [info] %s\n' "$(msg_tr 'systemctl unavailable; skipped live systemd service checks' '未检测到 systemctl，已跳过用户态服务状态探测')"
    fi

    local portal_backends=()
    local portal_unit
    for portal_unit in gnome wlr gtk; do
        if { "${has_systemctl}" && run_with_timeout 5 systemctl --user is-active --quiet "xdg-desktop-portal-${portal_unit}.service" 2>/dev/null; } \
            || { command -v pgrep >/dev/null 2>&1 && pgrep -u "${UID}" -f "xdg-desktop-portal-${portal_unit}" >/dev/null 2>&1; }; then
            portal_backends+=("${portal_unit}")
        fi
    done
    local portal_core="unavailable"
    if "${has_systemctl}"; then
        if run_with_timeout 5 systemctl --user is-active --quiet xdg-desktop-portal.service 2>/dev/null; then
            portal_core="active"
        else
            portal_core="inactive"
        fi
    fi
    local gnome_pkg="no"
    if command -v pacman >/dev/null 2>&1 && pacman -Q -- xdg-desktop-portal-gnome >/dev/null 2>&1; then
        gnome_pkg="yes"
    fi
    if (( ${#portal_backends[@]} > 0 )); then
        printf '  [ok] xdg-desktop-portal (%s), backends active: %s (gnome_installed=%s)\n' "${portal_core}" "${portal_backends[*]}" "${gnome_pkg}"
    else
        printf '  [info] xdg-desktop-portal (%s), %s (gnome_installed=%s)\n' \
            "${portal_core}" \
            "$(msg_tr 'no backend running on-demand yet' '当前尚无按需唤醒的门户后端进程')" \
            "${gnome_pkg}"
    fi

    local opt_tool opt_present=() opt_missing=()
    for opt_tool in yazi zeditor nvtop btop gpu-screen-recorder greetd doggo; do
        if command -v "${opt_tool}" >/dev/null 2>&1; then
            opt_present+=("${opt_tool}")
        else
            opt_missing+=("${opt_tool}")
        fi
    done
    printf '  [info] %s: %s\n' \
        "$(msg_tr 'Optional tools present' '已安装可选工具')" \
        "${opt_present[*]:-none}"
    if (( ${#opt_missing[@]} > 0 )); then
        printf '  [info] %s: %s\n' \
            "$(msg_tr 'Optional tools not installed' '未安装可选工具')" \
            "${opt_missing[*]}"
    fi

    print_pac_residuals_status

    printf '\n'
    print_system_cutover
    printf '\n'
    print_sudo_cleanup
    return "${healthy}"
}

run_uninstall() {
    local managed_rels=(
        "niri"
        "systemd/user/niridesk-niri.target"
        "systemd/user/niridesk-shell.service"
        "systemd/user/niri.service.d/10-gpu-render-guard.conf"
        "xdg-desktop-portal/niri-portals.conf"
        "xdg-desktop-portal-wlr/config"
    )

    printf '%s\n' "$(msg_tr '==> Planned uninstall actions:' '==> 计划执行的卸载与回退操作：')"
    local rel dest orig
    for rel in "${managed_rels[@]}"; do
        dest="${config_home}/${rel}"
        orig="$(lookup_original_backup "${rel}")"
        if [[ -e "${dest}" || -L "${dest}" ]]; then
            printf '  remove managed: %s\n' "${dest}"
        fi
        if [[ -n "${orig}" && ( -e "${orig}" || -L "${orig}" ) ]]; then
            printf '  restore backup: %s <- %s\n' "${dest}" "${orig}"
        fi
    done
    local b dst_bin
    for b in "${BINARIES[@]}"; do
        dst_bin="${bin_home}/${b}"
        if [[ -L "${dst_bin}" ]] && [[ "$(readlink -- "${dst_bin}")" == "${root}/target/"* ]]; then
            printf '  unlink binary:  %s\n' "${dst_bin}"
        fi
    done

    if "${dry_run}"; then
        printf '[dry-run] Complete; no changes made.\n'
        return 0
    fi

    if ! "${confirmed}"; then
        [[ -t 0 ]] || fail "Pass --yes to confirm non-interactive uninstall."
        local answer=""
        read -r -p "$(msg_tr 'Stop niridesk-shell and restore previous configuration? [y/N] ' '停止 niridesk-shell 并恢复原配置？ [y/N] ')" answer || exit 0
        case "${answer}" in
            y|Y|yes|YES) ;;
            *) printf '%s\n' "$(msg_tr 'Cancelled.' '已取消。')"; exit 0 ;;
        esac
    fi

    if command -v systemctl >/dev/null 2>&1; then
        run_with_timeout 10 systemctl --user stop niridesk-niri.target niridesk-shell.service >/dev/null 2>&1 || true
        run_with_timeout 10 systemctl --user disable niridesk-shell.service niridesk-niri.target >/dev/null 2>&1 || true
    fi

    local ts archive_dir
    ts="$(date -u +%Y%m%dT%H%M%SZ)"
    archive_dir="${state_dir}/removed-${ts}"

    for rel in "${managed_rels[@]}"; do
        dest="${config_home}/${rel}"
        orig="$(lookup_original_backup "${rel}")"
        if [[ -e "${dest}" || -L "${dest}" ]]; then
            mkdir -p -- "$(dirname -- "${archive_dir}/${rel}")"
            mv -f -- "${dest}" "${archive_dir}/${rel}"
        fi
        if [[ -n "${orig}" && ( -e "${orig}" || -L "${orig}" ) ]]; then
            mkdir -p -- "$(dirname -- "${dest}")"
            mv -f -- "${orig}" "${dest}"
            printf '  restored %s\n' "${dest}"
        elif [[ ! -e "${dest}" && ! -L "${dest}" ]]; then
            rmdir --ignore-fail-on-non-empty -- "$(dirname -- "${dest}")" 2>/dev/null || true
        fi
    done

    if [[ -f "${originals_manifest}" ]]; then
        mkdir -p -- "${archive_dir}"
        mv -f -- "${originals_manifest}" "${archive_dir}/deployment-originals.tsv"
    fi

    for b in "${BINARIES[@]}"; do
        dst_bin="${bin_home}/${b}"
        if [[ -L "${dst_bin}" ]] && [[ "$(readlink -- "${dst_bin}")" == "${root}/target/"* ]]; then
            rm -f -- "${dst_bin}"
            printf '  unlinked %s\n' "${dst_bin}"
        fi
    done

    local comp_path
    for comp_path in \
        "${data_home}/bash-completion/completions/niridesk-ctl" \
        "${config_home}/fish/completions/niridesk-ctl.fish" \
        "${data_home}/zsh/site-functions/_niridesk-ctl"; do
        if [[ -f "${comp_path}" || -L "${comp_path}" ]]; then
            rm -f -- "${comp_path}"
            printf '  removed completion %s\n' "${comp_path}"
        fi
    done

    reload_user_systemd
    printf '%s\n' "$(msg_tr 'Uninstall complete. Packages and user data in ~/.local/state/niridesk were preserved.' '卸载完成。已保留系统软件包及 ~/.local/state/niridesk 中的用户数据。')"
}


run_clean_cache() {
    local target_dir="${root}/target"
    local debug_dir="${target_dir}/debug"
    local before_sz="0"
    if [[ -d "${target_dir}" ]]; then
        before_sz="$(du -sh "${target_dir}" 2>/dev/null | awk '{print $1}')"
    fi

    if command -v cargo-sweep >/dev/null 2>&1; then
        printf '%s\n' "$(msg_tr "==> Pruning Cargo build artifacts older than 14 days via cargo-sweep (target before: ${before_sz})" "==> 使用 cargo-sweep 清理超过 14 天的 Cargo 构建缓存（清理前 target: ${before_sz}）")"
        if "${dry_run}"; then
            printf '  [dry-run] (cd "%s" && cargo sweep --time 14)\n' "${root}"
            return 0
        fi
        ( cd -- "${root}" && cargo sweep --time 14 )
    else
        printf '%s\n' "$(msg_tr "==> cargo-sweep not installed; safely removing target/debug while preserving target/release (target before: ${before_sz})" "==> 未安装 cargo-sweep；将安全清理 target/debug 并严格保留 target/release（清理前 target: ${before_sz}）")"
        if [[ -L "${debug_dir}" ]]; then
            fail "Refusing to remove symlinked debug directory: ${debug_dir}"
        fi
        if [[ ! -d "${debug_dir}" ]]; then
            printf '  %s\n' "$(msg_tr 'target/debug is already absent; nothing to clean.' 'target/debug 不存在，无需清理。')"
            return 0
        fi
        if "${dry_run}"; then
            local dbg_sz
            dbg_sz="$(du -sh "${debug_dir}" 2>/dev/null | awk '{print $1}')"
            printf '  [dry-run] rm -rf -- "%s" (%s; preserves "%s/release")\n' "${debug_dir}" "${dbg_sz}" "${target_dir}"
            return 0
        fi
        rm -rf -- "${debug_dir}"
    fi

    local after_sz="0"
    if [[ -d "${target_dir}" ]]; then
        after_sz="$(du -sh "${target_dir}" 2>/dev/null | awk '{print $1}')"
    fi
    printf '%s\n' "$(msg_tr "Done. Cargo target size: ${before_sz} -> ${after_sz}" "清理完成。Cargo target 体积：${before_sz} -> ${after_sz}")"
}

