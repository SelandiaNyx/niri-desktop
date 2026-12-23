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


# shellcheck source=tools/lib/common.sh
source "${root}/tools/lib/common.sh"
ui_lang="$(detect_ui_language)"

# shellcheck source=tools/lib/control-deploy.sh
source "${root}/tools/lib/control-deploy.sh"
# shellcheck source=tools/lib/control-status.sh
source "${root}/tools/lib/control-status.sh"

usage() {
    if [[ "${ui_lang}" == "zh_CN" ]]; then
        cat <<'HELP'
NiriDesk · 原生 Rust 空间桌面控制脚本（零 Python）
用法: ./control.sh [install|repair|build|update|status|doctor|check|clean-cache|bootstrap|uninstall|print-sudo-cleanup|print-cutover] [选项]
无参数且在交互终端运行时显示菜单。

操作命令:
  install / repair    构建 14-crate Rust release 工作区、原子链接全部 9 个原生组件并部署 Niri 与 systemd 用户单元
  build               仅构建 cargo build --workspace --release 并原子链接 ~/.local/bin/{niridesk-shell,niridesk-studio,niridesk-ctl,niridesk-lock,niridesk-wallpaperd,niridesk-stage,niridesk-greeter,niridesk-capture,niridesk-rgb}
  update              重新构建并同步本地配置，同时打印完整 Arch 包更新命令（绝不擅自自动执行 sudo）
  status / doctor     只读检查 Arch 依赖包、全部 9 个原生组件链接、配置文件、systemd 用户单元与可选系统级部署状态
  check               调用 ./check.sh 运行完整配置、Clippy、测试与全部原生组件自检
  clean-cache         清理过期 Cargo 调试构建缓存（优先 cargo-sweep，未装则安全清理 target/debug 并严格保留 target/release）
  bootstrap           调用 ./bootstrap.sh 执行从零到完整桌面的三档引导安装（lite | standard 默认 | full，0 AUR）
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
  install / repair    Build 14-crate release workspace, atomically link all 9 binaries, and deploy Niri & systemd user units
  build               Run cargo build --workspace --release and atomically link ~/.local/bin/{niridesk-shell,niridesk-studio,niridesk-ctl,niridesk-lock,niridesk-wallpaperd,niridesk-stage,niridesk-greeter,niridesk-capture,niridesk-rgb}
  update              Rebuild & redeploy local configuration and print full Arch upgrade command (never runs sudo unprompted)
  status / doctor     Read-only audit of Arch packages, all 9 native binaries, Niri symlinks, systemd user units & optional system cutover
  check               Delegate to ./check.sh ([--config|--tests|all])
  clean-cache         Prune stale Cargo debug cache (uses cargo-sweep if installed, otherwise safely clears target/debug while preserving target/release)
  bootstrap           Delegate to ./bootstrap.sh for 3-tier zero-to-desktop Arch setup (lite | standard [default] | full; 0 AUR)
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


if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    control_main "$@"
fi
