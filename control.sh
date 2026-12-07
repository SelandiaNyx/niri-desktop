#!/usr/bin/env bash
# Selandia Nyx Spatial Architecture · Zero-Python Desktop Lifecycle Controller
# Manages native Rust workspace builds, atomic ~/.local/bin symlinks, ~/.config/niri &
# systemd user unit deployment, safe rollback backups, and read-only sudo cleanup guidance.
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
config_home="${XDG_CONFIG_HOME:-$HOME/.config}"
state_home="${XDG_STATE_HOME:-$HOME/.local/state}"
bin_home="${XDG_BIN_HOME:-$HOME/.local/bin}"
state_dir="${state_home}/selandia-niri"
originals_manifest="${state_dir}/deployment-originals.tsv"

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
tr() {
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

usage() {
    if [[ "${ui_lang}" == "zh_CN" ]]; then
        cat <<'HELP'
Selandia Nyx · 原生 Rust 空间桌面控制脚本（零 Python）
用法: ./control.sh [install|build|update|status|check|uninstall|print-sudo-cleanup] [选项]
无参数且在交互终端运行时显示菜单。

操作命令:
  install             构建 Rust release 工作区、原子链接 ~/.local/bin 并部署 Niri 与 systemd 用户单元
  build               仅构建 cargo build --workspace --release 并更新 ~/.local/bin/{selandia-shell,selandia-studio,selandia-ctl,selandia-lock}
  update              重新构建并同步本地配置，同时打印完整 Arch 包更新命令（绝不擅自自动执行 sudo）
  status              只读检查 Arch 依赖包、Rust 二进制链接、配置文件与 systemd 部署状态
  check               调用 ./check.sh 运行完整配置、Clippy、测试与锁屏自检
  uninstall           停止用户服务、移除托管链接并安全恢复安装前备份（保留软件包与用户数据）
  print-sudo-cleanup  检查已被原生 Rust 替代的旧包逆向依赖，输出精确的 sudo pacman -Rn 清理命令

选项:
  --dry-run           仅预览计划操作，不写入文件或重载服务
  --no-packages       跳过 pacman 依赖清单检查
  --offline           Cargo 构建强制离线模式 (--offline)
  --yes               非交互确认 uninstall 操作
  -h, --help          显示本帮助信息
HELP
    else
        cat <<'HELP'
Selandia Nyx · Zero-Python Native Rust Spatial Desktop Controller
Usage: ./control.sh [install|build|update|status|check|uninstall|print-sudo-cleanup] [OPTIONS]
No arguments in an interactive terminal opens the action menu.

COMMANDS:
  install             Build release workspace, atomically link ~/.local/bin, and deploy Niri & systemd user units
  build               Run cargo build --workspace --release and atomically link ~/.local/bin/{selandia-shell,selandia-studio,selandia-ctl,selandia-lock}
  update              Rebuild & redeploy local configuration and print full Arch upgrade command (never runs sudo unprompted)
  status              Read-only audit of Arch packages, Rust binaries, Niri symlinks, and systemd user units
  check               Delegate to ./check.sh ([--config|--tests|all])
  uninstall           Stop user units, remove managed links, and restore pre-install backups (retains packages & user state)
  print-sudo-cleanup  Inspect reverse dependencies of obsolete packages and print exact sudo pacman -Rn command

OPTIONS:
  --dry-run           Preview operations without modifying files or services
  --no-packages       Skip pacman package inventory inspection
  --offline           Pass --offline to cargo build
  --yes               Non-interactive confirmation for uninstall
  -h, --help          Show this help
HELP
    fi
}

choose_action_interactive() {
    local choice
    while true; do
        printf '\n%s\n' \
            "$(tr 'Selandia Nyx · Spatial Desktop Controller' 'Selandia Nyx · 原生空间桌面管理')" \
            "$(tr '  1) Install (build + link + deploy)' '  1) 安装（编译 + 链接 + 部署）')" \
            "$(tr '  2) Build release binaries only' '  2) 仅编译并链接 Rust 组件')" \
            "$(tr '  3) Update configuration & binaries' '  3) 更新编译产物与本地配置')" \
            "$(tr '  4) Status' '  4) 查看部署状态')" \
            "$(tr '  5) Check (validate + clippy + tests)' '  5) 完整自检（check.sh）')" \
            "$(tr '  6) Print obsolete package cleanup (no sudo)' '  6) 打印旧包清理命令（不自动执行 sudo）')" \
            "$(tr '  7) Uninstall configuration' '  7) 卸载托管配置并恢复备份')" \
            "$(tr '  0) Exit' '  0) 退出')"
        if ! read -r -p "$(tr 'Choose [0-7]: ' '请选择 [0-7]：')" choice; then
            exit 0
        fi
        case "${choice}" in
            1) action="install"; return 0 ;;
            2) action="build"; return 0 ;;
            3) action="update"; return 0 ;;
            4) action="status"; return 0 ;;
            5) action="check"; return 0 ;;
            6) action="print-sudo-cleanup"; return 0 ;;
            7) action="uninstall"; return 0 ;;
            0|"") exit 0 ;;
            *) printf '%s\n' "$(tr 'Enter a number from 0 to 7.' '请输入 0 到 7 之间的数字。')" ;;
        esac
    done
}

systemd_escape_dq() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    s="${s//%/%%}"
    s="${s//\$/\$\$}"
    printf '"%s"' "${s}"
}

systemd_escape_path_prefix() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    s="${s//%/%%}"
    s="${s//\$/\$\$}"
    printf '%s' "${s}"
}

render_shell_service() {
    local tpl
    tpl="$(<"${root}/systemd/selandia-shell.service.in")"
    if [[ "${bin_home}" == *[[:space:]]* ]]; then
        local quoted_exec
        quoted_exec="$(systemd_escape_dq "${bin_home}/selandia-shell")"
        printf '%s\n' "${tpl//@BIN_DIR@\/selandia-shell/${quoted_exec}}"
    else
        local clean_bin
        clean_bin="$(systemd_escape_path_prefix "${bin_home}")"
        printf '%s\n' "${tpl//@BIN_DIR@/${clean_bin}}"
    fi
}

render_gpu_guard_dropin() {
    local tpl quoted_guard
    tpl="$(<"${root}/systemd/niri.service.d/10-gpu-render-guard.conf.in")"
    quoted_guard="$(systemd_escape_dq "${root}/tools/niri-render-guard.sh")"
    printf '%s\n' "${tpl//@RENDERGUARD@/${quoted_guard}}"
}

atomic_symlink() {
    local target="$1"
    local link_path="$2"
    local parent tmp_link
    parent="$(dirname -- "${link_path}")"
    mkdir -p -- "${parent}"
    tmp_link="${parent}/.tmp-link-$$-${RANDOM}"
    ln -sfn -- "${target}" "${tmp_link}"
    mv -Tf -- "${tmp_link}" "${link_path}"
}

atomic_write_file() {
    local dest="$1"
    local content="$2"
    local parent tmp_file
    parent="$(dirname -- "${dest}")"
    mkdir -p -- "${parent}"
    if [[ -L "${dest}" ]]; then
        rm -f -- "${dest}"
    fi
    tmp_file="$(mktemp "${parent}/.tmp-unit.XXXXXX")"
    printf '%s\n' "${content}" > "${tmp_file}"
    chmod 0644 -- "${tmp_file}"
    mv -f -- "${tmp_file}" "${dest}"
}

record_original_backup() {
    local rel_key="$1"
    local backup_path="$2"
    mkdir -p -- "${state_dir}"
    if [[ -f "${originals_manifest}" ]]; then
        if awk -F'\t' -v k="${rel_key}" '$1 == k { found=1 } END { exit(found ? 0 : 1) }' "${originals_manifest}"; then
            return 0
        fi
    fi
    printf '%s\t%s\n' "${rel_key}" "${backup_path}" >> "${originals_manifest}"
}

lookup_original_backup() {
    local rel_key="$1"
    if [[ -f "${originals_manifest}" ]]; then
        awk -F'\t' -v k="${rel_key}" '$1 == k { print $2; exit }' "${originals_manifest}"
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
        printf '%s\n' "$(tr 'pacman not found; skipping obsolete package scan.' '未检测到 pacman，跳过旧包扫描。')"
        return 0
    fi

    local candidates=(
        eww
        gtk-layer-shell
        anyrun
        swaync
        swaybg
        swayidle
        swaylock
        cliphist
        wlsunset
        python-gobject
        python-cairo
        gtk3
    )

    declare -A cand_set=()
    local pkg
    for pkg in "${candidates[@]}"; do
        if pacman -Q -- "${pkg}" >/dev/null 2>&1; then
            cand_set["${pkg}"]=1
        fi
    done

    local retained_notes=()
    local changed=true
    while "${changed}"; do
        changed=false
        for pkg in "${!cand_set[@]}"; do
            local req_line
            req_line="$(LC_ALL=C pacman -Qi -- "${pkg}" | awk -F': ' '/^Required By/{print $2}')"
            if [[ -z "${req_line}" || "${req_line}" == "None" ]]; then
                continue
            fi
            local reqs=()
            read -r -a reqs <<< "${req_line}"
            local ext=()
            local dep
            for dep in "${reqs[@]}"; do
                if [[ -z "${cand_set[${dep}]+present}" ]]; then
                    ext+=("${dep}")
                fi
            done
            if (( ${#ext[@]} > 0 )); then
                retained_notes+=("${pkg} (required by: ${ext[*]})")
                unset "cand_set[${pkg}]"
                changed=true
            fi
        done
    done

    local removable=()
    for pkg in "${candidates[@]}"; do
        if [[ -n "${cand_set[${pkg}]+present}" ]]; then
            removable+=("${pkg}")
        fi
    done

    printf '%s\n' "$(tr '==> Obsolete Legacy Package Cleanup Guide (no sudo executed):' '==> 旧版组件清理指引（不会自动执行 sudo）：')"
    if (( ${#removable[@]} > 0 )); then
        printf '  sudo pacman -Rn -- %s\n' "${removable[*]}"
    else
        printf '  %s\n' "$(tr 'No removable obsolete shell packages are currently installed.' '当前未安装需要清理的旧版桌面组件包。')"
    fi
    if (( ${#retained_notes[@]} > 0 )); then
        local note
        for note in "${retained_notes[@]}"; do
            printf '  [retained] %s\n' "${note}"
        done
    fi
}

BINARIES=(selandia-shell selandia-studio selandia-ctl selandia-lock)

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
        return 0
    fi

    printf '%s\n' "$(tr '==> Building native Rust release binaries...' '==> 正在编译原生 Rust release 工作区...')"
    if ! "${offline_mode}" && ( cd -- "${root}" && cargo build --workspace --release --offline ); then
        :
    else
        ( cd -- "${root}" && cargo "${cargo_args[@]}" )
    fi

    mkdir -p -- "${bin_home}"
    local b src_bin dst_bin
    for b in "${BINARIES[@]}"; do
        src_bin="${root}/target/release/${b}"
        [[ -x "${src_bin}" ]] || fail "Expected release binary missing: ${src_bin}"
        dst_bin="${bin_home}/${b}"
        atomic_symlink "${src_bin}" "${dst_bin}"
        printf '  linked %s -> %s\n' "${dst_bin}" "${src_bin}"
    done
}

reload_user_systemd() {
    if "${dry_run}"; then
        printf '[dry-run] systemctl --user daemon-reload\n'
        return 0
    fi
    if command -v systemctl >/dev/null 2>&1; then
        if timeout --kill-after=2s 10s systemctl --user daemon-reload >/dev/null 2>&1; then
            printf '%s\n' "$(tr '==> Reloaded systemd --user daemon.' '==> 已重载 systemd --user 守护进程。')"
        else
            printf '%s\n' "$(tr 'Note: systemd --user bus unavailable in current environment; run `systemctl --user daemon-reload` inside your desktop session.' '提示：当前环境未连接用户态 systemd 总线；进入桌面会话后可执行 `systemctl --user daemon-reload`。')"
        fi
    fi
}

deploy_configs() {
    command -v niri >/dev/null 2>&1 && {
        timeout --kill-after=2s 10s niri validate -c "${root}/niri/config.kdl"
        timeout --kill-after=2s 10s niri validate -c "${root}/niri/preview.kdl"
    }

    local ts backup_root
    ts="$(date -u +%Y%m%dT%H%M%SZ)"
    backup_root="${state_dir}/backups/${ts}"

    local shell_unit_text guard_dropin_text
    shell_unit_text="$(render_shell_service)"
    guard_dropin_text="$(render_gpu_guard_dropin)"

    # Managed symlink pairs: rel_key | source_target
    local link_keys=(
        "niri"
        "systemd/user/selandia-niri.target"
        "xdg-desktop-portal/niri-portals.conf"
        "xdg-desktop-portal-wlr/config"
    )
    local link_targets=(
        "${root}/niri"
        "${root}/systemd/selandia-niri.target"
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
        "systemd/user/selandia-shell.service"
        "systemd/user/niri.service.d/10-gpu-render-guard.conf"
    )
    local text_Payloads=(
        "${shell_unit_text}"
        "${guard_dropin_text}"
    )

    for i in "${!text_keys[@]}"; do
        rel="${text_keys[$i]}"
        expected="${text_Payloads[$i]}"
        dest="${config_home}/${rel}"
        if [[ -f "${dest}" && ! -L "${dest}" ]] && [[ "$(<"${dest}")" == "${expected}" ]]; then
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

    # Retire legacy pre-Nyx multi-daemon systemd unit files cleanly if present
    local obsolete_units=(
        "systemd/user/selandia-niri@.service"
        "systemd/user/selandia-lock@.service"
        "systemd/user/swaync.service.d/10-selandia.conf"
        "systemd/user/selandia-niri@wallpaper.service.d/10-audio-order.conf"
    )
    for rel in "${obsolete_units[@]}"; do
        dest="${config_home}/${rel}"
        if [[ -e "${dest}" || -L "${dest}" ]]; then
            if "${dry_run}"; then
                printf '[dry-run] retire legacy unit %s\n' "${dest}"
            else
                backup_dest="${backup_root}/retired/${rel}"
                mkdir -p -- "$(dirname -- "${backup_dest}")"
                mv -f -- "${dest}" "${backup_dest}"
                rmdir --ignore-fail-on-non-empty -- "$(dirname -- "${dest}")" 2>/dev/null || true
                printf '  retired legacy unit %s -> %s\n' "${dest}" "${backup_dest}"
            fi
        fi
    done
}

run_status() {
    local healthy=0
    printf '%s\n' "$(tr '==> 1. Required Official Arch Packages' '==> 1. 必需 Arch 官方仓库依赖')"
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

    printf '%s\n' "$(tr '==> 2. Native Rust Binaries (~/.local/bin)' '==> 2. 原生 Rust 组件链接 (~/.local/bin)')"
    local b dst_bin
    for b in "${BINARIES[@]}"; do
        dst_bin="${bin_home}/${b}"
        if [[ -x "${dst_bin}" ]]; then
            printf '  [ok] %s -> %s\n' "${dst_bin}" "$(readlink -f -- "${dst_bin}")"
        else
            printf '  [missing] %s (run `./control.sh build` or `./control.sh install`)\n' "${dst_bin}"
            healthy=1
        fi
    done

    printf '%s\n' "$(tr '==> 3. Configuration & systemd User Units' '==> 3. 配置文件与 systemd 用户单元')"
    local check_links=(
        "${config_home}/niri|${root}/niri"
        "${config_home}/systemd/user/selandia-niri.target|${root}/systemd/selandia-niri.target"
        "${config_home}/xdg-desktop-portal/niri-portals.conf|${root}/portals/niri-portals.conf"
        "${config_home}/xdg-desktop-portal-wlr/config|${root}/portals/xdg-desktop-portal-wlr.conf"
    )
    local pair path target
    for pair in "${check_links[@]}"; do
        path="${pair%%|*}"
        target="${pair#*|}"
        if [[ -L "${path}" ]] && [[ "$(readlink -- "${path}")" == "${target}" ]]; then
            printf '  [ok] %s -> %s\n' "${path}" "${target}"
        else
            printf '  [drift/missing] %s (expected symlink -> %s)\n' "${path}" "${target}"
            healthy=1
        fi
    done

    local shell_unit="${config_home}/systemd/user/selandia-shell.service"
    local guard_unit="${config_home}/systemd/user/niri.service.d/10-gpu-render-guard.conf"
    if [[ -f "${shell_unit}" && ! -L "${shell_unit}" ]] && [[ "$(<"${shell_unit}")" == "$(render_shell_service)" ]]; then
        printf '  [ok] %s\n' "${shell_unit}"
    else
        printf '  [drift/missing] %s\n' "${shell_unit}"
        healthy=1
    fi
    if [[ -f "${guard_unit}" && ! -L "${guard_unit}" ]] && [[ "$(<"${guard_unit}")" == "$(render_gpu_guard_dropin)" ]]; then
        printf '  [ok] %s\n' "${guard_unit}"
    else
        printf '  [drift/missing] %s\n' "${guard_unit}"
        healthy=1
    fi

    printf '\n'
    print_sudo_cleanup
    return "${healthy}"
}

run_uninstall() {
    local managed_rels=(
        "niri"
        "systemd/user/selandia-niri.target"
        "systemd/user/selandia-shell.service"
        "systemd/user/niri.service.d/10-gpu-render-guard.conf"
        "xdg-desktop-portal/niri-portals.conf"
        "xdg-desktop-portal-wlr/config"
    )

    printf '%s\n' "$(tr '==> Planned uninstall actions:' '==> 计划执行的卸载与回退操作：')"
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
        read -r -p "$(tr 'Stop selandia-shell and restore previous configuration? [y/N] ' '停止 selandia-shell 并恢复原配置？ [y/N] ')" answer || exit 0
        case "${answer}" in
            y|Y|yes|YES) ;;
            *) printf '%s\n' "$(tr 'Cancelled.' '已取消。')"; exit 0 ;;
        esac
    fi

    if command -v systemctl >/dev/null 2>&1; then
        timeout --kill-after=2s 10s systemctl --user stop selandia-niri.target selandia-shell.service >/dev/null 2>&1 || true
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

    reload_user_systemd
    printf '%s\n' "$(tr 'Uninstall complete. Packages and user data in ~/.local/state/selandia-niri were preserved.' '卸载完成。已保留系统软件包及 ~/.local/state/selandia-niri 中的用户数据。')"
}

action=""
dry_run=false
skip_packages=false
offline_mode=false
confirmed=false
check_forward_args=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        install|build|update|status|check|uninstall|print-sudo-cleanup|repair)
            [[ -z "${action}" ]] || fail "Specify only one action command."
            action="$1"
            [[ "${action}" != "repair" ]] || action="install"
            shift
            ;;
        --dry-run)
            dry_run=true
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
        --yes)
            confirmed=true
            shift
            ;;
        --config|--tests|all)
            if [[ "${action}" == "check" ]]; then
                check_forward_args+=("$1")
                shift
            else
                fail "Option $1 is only valid with './control.sh check'."
            fi
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            fail "Unknown argument: $1"
            ;;
    esac
done

if [[ -z "${action}" ]]; then
    if [[ -t 0 && -t 1 ]]; then
        choose_action_interactive
    else
        usage
        exit 0
    fi
fi

[[ "${config_home}" == /* && "${state_home}" == /* && "${bin_home}" == /* ]] || fail "XDG paths must be absolute."

if [[ "${action}" == "check" ]]; then
    exec "${root}/check.sh" "${check_forward_args[@]}"
fi

if [[ "${action}" == "print-sudo-cleanup" ]]; then
    print_sudo_cleanup
    exit 0
fi

if [[ "${action}" == "status" ]]; then
    run_status
    exit $?
fi

if ! "${dry_run}"; then
    [[ "${EUID}" -ne 0 ]] || fail "Run as your desktop user, never with sudo."
    command -v flock >/dev/null 2>&1 || fail "flock (util-linux) is required."
    [[ ! -L "${state_dir}" ]] || fail "State directory ${state_dir} must not be a symlink."
    mkdir -p -- "${state_dir}"
    [[ ! -L "${state_dir}/control.lock" ]] || fail "Lock file must not be a symlink."
    (umask 077 && : >> "${state_dir}/control.lock")
    exec 9>>"${state_dir}/control.lock"
    flock -n 9 || fail "Another control.sh operation is currently running."
fi

case "${action}" in
    build)
        build_and_link_binaries
        ;;
    install|update)
        if ! "${skip_packages}"; then
            inspect_packages
            if (( ${#MISSING_PACKAGES[@]} > 0 )); then
                printf '%s\n' "$(tr '==> Missing required official Arch packages (run manually in terminal before installing):' '==> 检测到缺少必需的 Arch 官方软件包（请先在终端手动执行以下命令安装）：')"
                printf '  sudo pacman -Syu --needed -- %s\n' "${MISSING_PACKAGES[*]}"
                if ! "${dry_run}"; then
                    fail "Install missing official packages first, or pass --no-packages if already provided manually."
                fi
            elif [[ "${action}" == "update" ]]; then
                printf '%s\n' "$(tr '==> Optional full Arch package sync command (not executed automatically):' '==> 可选完整 Arch 软件包同步命令（不会擅自自动执行 sudo）：')"
                printf '  sudo pacman -Syu --needed -- %s\n' "${REQUIRED_PACKAGES[*]}"
            fi
        fi
        build_and_link_binaries
        deploy_configs
        reload_user_systemd
        printf '\n'
        print_sudo_cleanup
        if ! "${dry_run}"; then
            printf '\n%s\n' "$(tr 'Done. Start or reload with `systemctl --user restart selandia-shell.service` (or press Super+Ctrl+R in Niri).' '部署完成。在 Niri 会话中可执行 `systemctl --user restart selandia-shell.service` 或按 Super+Ctrl+R 热重载。')"
        fi
        ;;
    uninstall)
        run_uninstall
        ;;
esac
