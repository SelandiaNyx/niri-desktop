#!/usr/bin/env bash
# NiriDesk Spatial Architecture · Zero-Python Desktop Lifecycle Controller
# Manages native Rust workspace builds, atomic ~/.local/bin symlinks, ~/.config/niri &
# systemd user unit deployment, safe rollback backups, and read-only sudo cleanup guidance.
# Allow `check.sh` to source rendering helpers directly without enabling `-e` or running CLI dispatch.
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    set -euo pipefail
fi

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
config_home="${XDG_CONFIG_HOME:-$HOME/.config}"
data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
state_home="${XDG_STATE_HOME:-$HOME/.local/state}"
bin_home="${XDG_BIN_HOME:-$HOME/.local/bin}"
state_dir="${state_home}/niridesk"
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
NiriDesk · 原生 Rust 空间桌面控制脚本（零 Python）
用法: ./control.sh [install|repair|build|update|status|doctor|check|clean-cache|bootstrap|uninstall|print-sudo-cleanup|print-cutover] [选项]
无参数且在交互终端运行时显示菜单。

操作命令:
  install / repair    构建 13-crate Rust release 工作区、原子链接全部 9 个原生组件并部署 Niri 与 systemd 用户单元
  build               仅构建 cargo build --workspace --release 并原子链接 ~/.local/bin/{niridesk-shell,niridesk-studio,niridesk-ctl,niridesk-lock,niridesk-wallpaperd,niridesk-stage,niridesk-greeter,niridesk-capture,niridesk-rgb}
  update              重新构建并同步本地配置，同时打印完整 Arch 包更新命令（绝不擅自自动执行 sudo）
  status / doctor     只读检查 Arch 依赖包、全部 9 个原生组件链接、配置文件、systemd 用户单元与可选系统级部署状态
  check               调用 ./check.sh 运行完整配置、Clippy、测试与全部原生组件自检
  clean-cache         清理过期 Cargo 调试构建缓存（优先 cargo-sweep，未装则安全清理 target/debug 并严格保留 target/release）
  bootstrap           调用 ./bootstrap.sh 执行从零到完整桌面的全自动引导安装（硬件驱动、软件套件、构建与系统服务）
  uninstall           停止用户服务、移除托管链接并安全恢复安装前备份（保留软件包与用户数据）
  print-sudo-cleanup  检查已被原生 Rust 替代的旧包逆向依赖，输出精确的 sudo pacman -Rn 清理命令
  print-cutover       只读检查可选系统级文件（greetd、udev 规则、snapper 重试 drop-in）部署状态并打印手动 sudo 安装指引

选项:
  --dry-run           仅预览计划操作，不写入文件或重载服务
  --no-packages       跳过 pacman 依赖清单检查
  --offline           Cargo 构建强制离线模式 (--offline)
  --yes               非交互确认 uninstall 操作
  -h, --help          显示本帮助信息
HELP
    else
        cat <<'HELP'
NiriDesk · Zero-Python Native Rust Spatial Desktop Controller
Usage: ./control.sh [install|repair|build|update|status|doctor|check|clean-cache|bootstrap|uninstall|print-sudo-cleanup|print-cutover] [OPTIONS]
No arguments in an interactive terminal opens the action menu.

COMMANDS:
  install / repair    Build 13-crate release workspace, atomically link all 9 binaries, and deploy Niri & systemd user units
  build               Run cargo build --workspace --release and atomically link ~/.local/bin/{niridesk-shell,niridesk-studio,niridesk-ctl,niridesk-lock,niridesk-wallpaperd,niridesk-stage,niridesk-greeter,niridesk-capture,niridesk-rgb}
  update              Rebuild & redeploy local configuration and print full Arch upgrade command (never runs sudo unprompted)
  status / doctor     Read-only audit of Arch packages, all 9 native binaries, Niri symlinks, systemd user units & optional system cutover
  check               Delegate to ./check.sh ([--config|--tests|all])
  clean-cache         Prune stale Cargo debug cache (uses cargo-sweep if installed, otherwise safely clears target/debug while preserving target/release)
  bootstrap           Delegate to ./bootstrap.sh for zero-to-desktop Arch setup (auto hardware drivers, suites, build & system cutover)
  uninstall           Stop user units, remove managed links, and restore pre-install backups (retains packages & user state)
  print-sudo-cleanup  Inspect reverse dependencies of obsolete packages and print exact sudo pacman -Rn command
  print-cutover       Read-only audit of optional system-level files (greetd, RGB udev rules, snapper drop-in) & manual sudo guide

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
            "$(msg_tr 'NiriDesk · Spatial Desktop Controller' 'NiriDesk · 原生空间桌面管理')" \
            "$(msg_tr '  1) Install (build + link + deploy)' '  1) 安装（编译 + 链接 + 部署）')" \
            "$(msg_tr '  2) Build all 9 release binaries only' '  2) 仅编译并链接全部 9 个原生 Rust 组件')" \
            "$(msg_tr '  3) Update configuration & binaries' '  3) 更新编译产物与本地配置')" \
            "$(msg_tr '  4) Status / Doctor' '  4) 查看部署状态与诊断')" \
            "$(msg_tr '  5) Check (validate + clippy + tests)' '  5) 完整自检（check.sh）')" \
            "$(msg_tr '  6) Print obsolete package cleanup (no sudo)' '  6) 打印旧包清理命令（不自动执行 sudo）')" \
            "$(msg_tr '  7) Print optional system cutover status (no sudo)' '  7) 查看可选系统级部署状态与手动命令（不执行 sudo）')" \
            "$(msg_tr '  8) Uninstall configuration' '  8) 卸载托管配置并恢复备份')" \
            "$(msg_tr '  9) Zero-to-Desktop Arch Bootstrap (./bootstrap.sh)' '  9) 零基础一键引导部署完整桌面（bootstrap.sh）')" \
            "$(msg_tr '  0) Exit' '  0) 退出')"
        if ! read -r -p "$(msg_tr 'Choose [0-9]: ' '请选择 [0-9]：')" choice; then
            exit 0
        fi
        case "${choice}" in
            1) action="install"; return 0 ;;
            2) action="build"; return 0 ;;
            3) action="update"; return 0 ;;
            4) action="status"; return 0 ;;
            5) action="check"; return 0 ;;
            6) action="print-sudo-cleanup"; return 0 ;;
            7) action="print-cutover"; return 0 ;;
            8) action="uninstall"; return 0 ;;
            9) action="bootstrap"; return 0 ;;
            0|"") exit 0 ;;
            *) printf '%s\n' "$(msg_tr 'Enter a number from 0 to 9.' '请输入 0 到 9 之间的数字。')" ;;
        esac
    done
}

# Literal substring replacement immune to Bash 5.2+/5.3 `patsub_replacement` (`&` expansion)
# and sed/awk escape pitfalls. Handles spaces, `'`, `&`, `\`, `%`, and `$` verbatim.
replace_literal() {
    local haystack="$1"
    local needle="$2"
    local replacement="$3"
    local out=""
    while [[ "${haystack}" == *"${needle}"* ]]; do
        out+="${haystack%%"${needle}"*}${replacement}"
        haystack="${haystack#*"${needle}"}"
    done
    printf '%s' "${out}${haystack}"
}

systemd_escape_dq() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    s="${s//%/%%}"
    s="${s//\$/\$\$}"
    printf '"%s"' "${s}"
}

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
        printf '  sudo pacman -Rn -- %s\n' "${removable[*]}"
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

control_main() {
    action=""
    dry_run=false
    skip_packages=false
    offline_mode=false
    confirmed=false
    check_forward_args=()
    bootstrap_forward_args=()

    while [[ $# -gt 0 ]]; do
        case "$1" in
            bootstrap)
                [[ -z "${action}" ]] || fail "Specify only one action command."
                action="bootstrap"
                shift
                if "${dry_run}"; then
                    bootstrap_forward_args+=(--dry-run)
                fi
                if "${skip_packages}"; then
                    bootstrap_forward_args+=(--no-packages)
                fi
                if "${offline_mode}"; then
                    bootstrap_forward_args+=(--offline)
                fi
                if "${confirmed}"; then
                    bootstrap_forward_args+=(--yes)
                fi
                bootstrap_forward_args+=("$@")
                break
                ;;
            install|build|update|status|doctor|check|clean-cache|uninstall|print-sudo-cleanup|print-cutover|repair)
                [[ -z "${action}" ]] || fail "Specify only one action command."
                action="$1"
                [[ "${action}" != "repair" ]] || action="install"
                [[ "${action}" != "doctor" ]] || action="status"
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
        exec "${root}/check.sh" "${check_forward_args[@]+"${check_forward_args[@]}"}"
    fi

    if [[ "${action}" == "bootstrap" ]]; then
        [[ -x "${root}/bootstrap.sh" ]] || fail "Missing executable bootstrap script: ${root}/bootstrap.sh"
        exec "${root}/bootstrap.sh" "${bootstrap_forward_args[@]+"${bootstrap_forward_args[@]}"}"
    fi

    if [[ "${action}" == "print-sudo-cleanup" ]]; then
        print_sudo_cleanup
        exit 0
    fi

    if [[ "${action}" == "print-cutover" ]]; then
        print_system_cutover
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
                    printf '%s\n' "$(msg_tr '==> Missing required official Arch packages (run manually in terminal before installing):' '==> 检测到缺少必需的 Arch 官方软件包（请先在终端手动执行以下命令安装）：')"
                    printf '  sudo pacman -Syu --needed -- %s\n' "${MISSING_PACKAGES[*]}"
                    if ! "${dry_run}"; then
                        fail "Install missing official packages first, or pass --no-packages if already provided manually."
                    fi
                elif [[ "${action}" == "update" ]]; then
                    printf '%s\n' "$(msg_tr '==> Optional full Arch package sync command (not executed automatically):' '==> 可选完整 Arch 软件包同步命令（不会擅自自动执行 sudo）：')"
                    printf '  sudo pacman -Syu --needed -- %s\n' "${REQUIRED_PACKAGES[*]}"
                fi
            fi
            build_and_link_binaries
            deploy_configs
            reload_user_systemd
            printf '\n'
            print_sudo_cleanup
            if ! "${dry_run}"; then
                printf '\n%s\n' "$(msg_tr 'Done. Start or reload with "systemctl --user restart niridesk-shell.service" (or press Super+Ctrl+R in Niri).' '部署完成。在 Niri 会话中可执行 "systemctl --user restart niridesk-shell.service" 或按 Super+Ctrl+R 热重载。')"
            fi
            ;;
        uninstall)
            run_uninstall
            ;;
        clean-cache)
            run_clean_cache
            ;;
    esac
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

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    control_main "$@"
fi
