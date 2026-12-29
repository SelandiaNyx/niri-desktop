#!/usr/bin/env bash
# Binary staleness detector, unit status audit, `.pacnew`/`.pacsave` check, `status`, `uninstall`,
# and `clean-cache` subcommands sourced by `control.sh`.
#
# Responsibility:
#   - Implements read-only health/status diagnostics (`run_status`), safe reversible uninstall
#     (`run_uninstall`), and Cargo target cache cleanup (`run_clean_cache`, preserving release).
# Boundaries:
#   - Sourced library only; never invokes `sudo`; only uninstall updates deployment records.
# shellcheck disable=SC2154

is_release_binary_stale() {
    local bin_name="$1"
    local bin_path="$2"
    [[ -e "${bin_path}" ]] || return 1
    local probe_paths=("${root}/Cargo.toml")
    [[ -f "${root}/Cargo.lock" ]] && probe_paths+=("${root}/Cargo.lock")
    # Follow the workspace's actual runtime/build edges. A hand-maintained list
    # missed shared protocol, filesystem and process code after crate splits.
    # No network, lock-file update, production build or dev-only dependencies.
    local package="${bin_name}" tree="" dep suffix
    case "${package}" in
        niridesk-scheduler) package=niridesk-process ;;
        niridesk-admin|niridesk-accounts) package=niridesk-config ;;
    esac
    if [[ "${package}" =~ ^niridesk-[a-z0-9-]+$ ]] && command -v cargo >/dev/null 2>&1; then
        tree="$(timeout --kill-after=2s 6s cargo tree --manifest-path "${root}/Cargo.toml" \
            --locked --offline --color never --edges normal,build -p "${package}" \
            --prefix none --format '{p}' 2>/dev/null | head -c 2097152)" || tree=""
    fi
    if [[ -n "${tree}" && ${#tree} -lt 2097152 ]]; then
        local -A checked=()
        while read -r dep suffix; do
            [[ "${dep}" =~ ^niridesk-[a-z0-9-]+$ && "${suffix}" == v[0-9]* ]] || continue
            if [[ -z "${checked[${dep}]:-}" && -d "${root}/crates/${dep}" ]]; then
                checked["${dep}"]=1
                probe_paths+=("${root}/crates/${dep}")
            fi
        done <<< "${tree}"
    fi
    # A system without Cargo can still report a possible stale checkout.
    if (( ${#probe_paths[@]} <= 2 )) && [[ -d "${root}/crates" ]]; then
        probe_paths+=("${root}/crates")
    fi
    local newer_src=""
    newer_src="$(find "${probe_paths[@]}" -type f \( -name '*.rs' -o -name 'Cargo.toml' -o -name 'Cargo.lock' \) -newer "${bin_path}" -print -quit 2>/dev/null || true)"
    [[ -n "${newer_src}" ]]
}

# Never execute an installed helper to identify it. Validate root ownership,
# mode, capabilities and parents before looking at any bytes. A file in
# /usr/bin may belong to a package built with different flags than our checkout.
system_helper_file_is_trusted() {
    local path="$1" dir meta caps
    [[ "$path" == /* && -f "$path" && -s "$path" && -x "$path" && ! -L "$path" ]] || return 1
    [[ "$(run_with_timeout 3 stat -c '%u:%g:%a' -- "$path")" == 0:0:755 ]] || return 1
    dir="${path%/*}"
    while [[ -n "$dir" ]]; do
        [[ -d "$dir" && ! -L "$dir" ]] || return 1
        meta="$(run_with_timeout 3 stat -c '%u:%a' -- "$dir")" || return 1
        [[ "$meta" =~ ^0:[0-7]{3,4}$ ]] && (( (8#${meta#*:} & 0022) == 0 )) || return 1
        dir="${dir%/*}"
    done
    caps="$(run_with_timeout 3 getcap "$path" 2>/dev/null)" || return 1
    [[ -z "$caps" ]]
}

system_helper_status() {
    local name="$1" local_bin="$2" packaged="$3" path src="${root}/target/release/$1"
    local trusted=true
    for path in "$local_bin" "$packaged"; do
        [[ -e "$path" || -L "$path" ]] || continue
        if ! system_helper_file_is_trusted "$path"; then
            printf '  [%s] %s\n' "$(msg_tr 'Cannot verify helper permissions' '无法核实助手权限')" "$path"
            trusted=false
            continue
        fi
        if [[ "$path" == "$local_bin" && -f "$src" && ! -L "$src" ]]; then
            if ! run_with_timeout 5 cmp -s -- "$src" "$path" || is_release_binary_stale "$name" "$src"; then
                printf '  [%s] %s\n' "$(msg_tr 'Checkout or build differs' '源码或构建版本有变化')" "$path"
                return 1
            fi
        fi
        printf '  [%s] %s (root:root 0755)\n' "$(msg_tr 'Installed' '已安装')" "$path"
        if "$trusted"; then return 0; else return 1; fi
    done
    if "$trusted"; then
        printf '  [%s] %s\n' "$(msg_tr 'System helper not installed' '未安装系统助手')" "$name"
    fi
    return 1
}

check_rendered_unit_status() {
    local unit_path="$1"
    local rendered_text="$2"
    if [[ ! -e "${unit_path}" && ! -L "${unit_path}" ]]; then
        printf '  [missing] %s (run "./control.sh install")\n' "${unit_path}"
        healthy=1
    elif [[ -L "${unit_path}" ]]; then
        printf '  [drift] %s %s\n' "${unit_path}" "$(msg_tr 'is a symlink. Review local changes before updating.' '是符号链接，请先核对本地改动。')"
        healthy=1
    elif [[ ! -r "${unit_path}" || "$(<"${unit_path}")" != "${rendered_text}" ]]; then
        printf '  [drift] %s %s\n' "${unit_path}" "$(msg_tr 'differs from the template. Updates preserve local edits.' '与模板不一致，更新时会保留本地改动。')"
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
    for opt_tool in yazi zeditor nvtop btop ffmpeg greetd doggo; do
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

run_clean_cache() {
    local target_dir="${root}/target"
    [[ ! -L "${target_dir}" ]] || fail "Refusing to clean a symlinked target directory."
    local debug_dir="${target_dir}/debug"
    local before_sz="0"
    if [[ -d "${target_dir}" ]]; then
        before_sz="$(du -sh -- "${target_dir}" 2>/dev/null | awk '{print $1}')"
    fi

    if command -v cargo-sweep >/dev/null 2>&1; then
        printf '%s\n' "$(msg_tr "==> Pruning Cargo build artifacts older than 14 days via cargo-sweep (target before: ${before_sz})" "==> 使用 cargo-sweep 清理超过 14 天的 Cargo 构建缓存（清理前 target: ${before_sz}）")"
        if "${dry_run}"; then
            printf '  [dry-run] (cd "%s" && cargo sweep --time 14)\n' "${root}"
            return 0
        fi
        ( cd -- "${root}" && CARGO_TARGET_DIR="${target_dir}" run_with_timeout 600 cargo sweep --time 14 )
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
            dbg_sz="$(du -sh -- "${debug_dir}" 2>/dev/null | awk '{print $1}')"
            printf '  [dry-run] rm -rf -- "%s" (%s; preserves "%s/release")\n' "${debug_dir}" "${dbg_sz}" "${target_dir}"
            return 0
        fi
        rm -rf -- "${debug_dir}"
    fi

    local after_sz="0"
    if [[ -d "${target_dir}" ]]; then
        after_sz="$(du -sh -- "${target_dir}" 2>/dev/null | awk '{print $1}')"
    fi
    printf '%s\n' "$(msg_tr "Done. Cargo target size: ${before_sz} -> ${after_sz}" "清理完成。Cargo target 体积：${before_sz} -> ${after_sz}")"
}


run_uninstall() {
    local key dest stop_shell=false
    deployment_load
    printf '%s\n' "$(msg_tr '==> Planned uninstall actions' '==> 计划执行的卸载与回退操作')"
    for key in "${deployment_keys[@]}"; do
        dest="${deployment_dest[${key}]}"
        if [[ -z "${deployment_orig[${key}]:-}" ]]; then
            if [[ -e "${dest}" || -L "${dest}" ]]; then
                printf '  %s %s\n' "$(msg_tr 'Keeping untracked entry' '保留未登记的文件')" "${dest}"
            fi
            continue
        fi
        deployment_plan_item "${key}" "${deployment_orig[${key}]}"
    done
    if (( ${#deployment_plan[@]} == 0 )); then
        printf '%s\n' "$(msg_tr 'No unchanged managed files to remove.' '没有可以安全卸载的托管文件。')"
        return 0
    fi
    "${dry_run}" && return 0
    if ! "${confirmed}"; then
        [[ -t 0 ]] || fail "Pass --yes to confirm non-interactive uninstall."
        local answer=""
        read -r -p "$(msg_tr 'Remove listed entries and restore backups? [y/N] ' '移除列出的托管项并恢复备份？ [y/N] ')" answer || exit 0
        case "${answer}" in
            y|Y|yes|YES) ;;
            *) printf '%s\n' "$(msg_tr 'Cancelled.' '已取消。')"; exit 0 ;;
        esac
    fi
    if [[ "${deployment_before[systemd/user/niridesk-shell.service]:--}" != - ]]; then
        stop_shell=true
    fi
    deployment_begin
    deployment_commit
    # control.sh never enables a unit. Disabling by name would remove unrelated
    # administrator-created wants links. Stop just the successfully removed shell.
    if "${stop_shell}" && command -v systemctl >/dev/null 2>&1; then
        run_with_timeout 10 systemctl --user stop niridesk-shell.service >/dev/null 2>&1 || true
    fi
    reload_user_systemd
    printf '%s\n' "$(msg_tr 'Uninstall complete. Packages, backups and user data were preserved.' '卸载完成。已保留系统软件包、备份与用户数据。')"
}
