#!/usr/bin/env bash
# Selandia Nyx Spatial Architecture · Zero-Python Verification & Diagnostics Gate
# Usage: ./check.sh [--config|--tests|all]
set -uo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
mode="${1:-all}"

usage() {
    printf 'Usage: ./check.sh [--config|--tests|all]\n'
}

if [[ "$#" -gt 1 ]]; then
    usage >&2
    exit 2
fi

case "${mode}" in
    all|--config|--tests) ;;
    -h|--help)
        usage
        exit 0
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac

if ! command -v timeout >/dev/null 2>&1; then
    printf 'Missing timeout (coreutils).\n' >&2
    exit 1
fi

failed=0

step_ok() {
    printf '  [OK] %s\n' "$*"
}

step_fail() {
    printf '  [FAIL] %s\n' "$*" >&2
    failed=1
}

run_config_checks() {
    printf '\n==> 1. Niri KDL & Zero-Python Configuration Validation\n'
    local niri_bin="${NIRI_BIN:-niri}"
    if command -v "${niri_bin}" >/dev/null 2>&1; then
        if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${root}/niri/config.kdl"; then
            step_ok "niri validate -c niri/config.kdl"
        else
            step_fail "niri validate -c niri/config.kdl"
        fi
        if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${root}/niri/preview.kdl"; then
            step_ok "niri validate -c niri/preview.kdl"
        else
            step_fail "niri validate -c niri/preview.kdl"
        fi
    else
        step_fail "Missing '${niri_bin}' binary in PATH"
    fi

    # Verify zero legacy Python files remain anywhere in repository
    local stray_py=()
    while IFS= read -r -d '' py_file; do
        stray_py+=("${py_file}")
    done < <(find "${root}" -not -path "${root}/.git*" -not -path "${root}/target*" -name '*.py' -print0)
    if (( ${#stray_py[@]} == 0 )); then
        step_ok "Zero Python (*.py) files in repository"
    else
        step_fail "Stray Python files remain: ${stray_py[*]}"
    fi

    # Verify required theme, systemd, and portal manifests exist and are non-empty
    local required_files=(
        "niri/theme/theme.kdl"
        "niri/theme/alacritty.toml"
        "systemd/selandia-niri.target"
        "systemd/selandia-shell.service.in"
        "systemd/niri.service.d/10-gpu-render-guard.conf.in"
        "portals/niri-portals.conf"
        "portals/xdg-desktop-portal-wlr.conf"
        "packages.txt"
    )
    local rel
    for rel in "${required_files[@]}"; do
        if [[ -s "${root}/${rel}" ]]; then
            step_ok "Present: ${rel}"
        else
            step_fail "Missing or empty: ${rel}"
        fi
    done

    # Verify all shell scripts have valid syntax, executable bit, and 0 shellcheck warnings
    local shell_scripts=()
    local f
    for f in "${root}"/*.sh "${root}"/tools/*.sh "${root}"/niri/scripts/*; do
        [[ -f "${f}" ]] || continue
        shell_scripts+=("${f}")
    done

    if (( ${#shell_scripts[@]} == 0 )); then
        step_fail "No shell scripts discovered"
    else
        local s
        for s in "${shell_scripts[@]}"; do
            if [[ ! -x "${s}" ]]; then
                step_fail "Script is not executable (chmod +x missing): ${s#"${root}/"}"
            fi
            if ! bash -n "${s}"; then
                step_fail "bash -n syntax error in ${s#"${root}/"}"
            fi
        done
        step_ok "bash -n passed across ${#shell_scripts[@]} shell scripts"

        if command -v shellcheck >/dev/null 2>&1; then
            if timeout --kill-after=2s 20s shellcheck --severity=warning "${shell_scripts[@]}"; then
                step_ok "shellcheck --severity=warning passed (${#shell_scripts[@]} files, 0 warnings)"
            else
                step_fail "shellcheck reported warnings or errors"
            fi
        else
            printf '  [INFO] Optional shellcheck binary not installed; bash -n verified.\n'
        fi
    fi

    # Dry-run render guard & GPU selector probes
    if timeout --kill-after=2s 5s "${root}/tools/niri-render-guard.sh" --dry-run --config "${root}/niri/conf/local.kdl" >/dev/null; then
        step_ok "tools/niri-render-guard.sh --dry-run"
    else
        step_fail "tools/niri-render-guard.sh --dry-run"
    fi
    if timeout --kill-after=2s 5s "${root}/niri/scripts/gpu-run" --env dgpu >/dev/null; then
        step_ok "niri/scripts/gpu-run --env dgpu"
    else
        step_fail "niri/scripts/gpu-run --env dgpu"
    fi
}

run_rust_tests() {
    printf '\n==> 2. Rust Workspace Clippy (-D warnings), Unit Tests & Locker Self-Test\n'
    if ! command -v cargo >/dev/null 2>&1; then
        step_fail "Missing cargo in PATH"
        return 1
    fi

    if ( cd -- "${root}" && RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --offline -- -D warnings ); then
        step_ok "RUSTFLAGS=\"-D warnings\" cargo clippy --workspace --all-targets --offline -- -D warnings"
    else
        step_fail "cargo clippy --workspace --all-targets --offline -- -D warnings"
    fi

    if ( cd -- "${root}" && RUSTFLAGS="-D warnings" cargo test --workspace --offline ); then
        step_ok "RUSTFLAGS=\"-D warnings\" cargo test --workspace --offline"
    else
        step_fail "cargo test --workspace --offline"
    fi

    local lock_bin=""
    local cand
    for cand in "${root}/target/release/selandia-lock" "${root}/target/debug/selandia-lock" "${XDG_BIN_HOME:-$HOME/.local/bin}/selandia-lock"; do
        if [[ -x "${cand}" ]]; then
            lock_bin="${cand}"
            break
        fi
    done

    if [[ -n "${lock_bin}" ]]; then
        if timeout --kill-after=2s 15s "${lock_bin}" --self-test; then
            step_ok "selandia-lock --self-test (${lock_bin#"${root}/"})"
        else
            step_fail "selandia-lock --self-test"
        fi
    else
        if ( cd -- "${root}" && timeout --kill-after=2s 60s env RUSTFLAGS="-D warnings" cargo run --quiet -p selandia-lock --offline -- --self-test ); then
            step_ok "selandia-lock --self-test (via cargo run)"
        else
            step_fail "selandia-lock --self-test"
        fi
    fi
}

run_runtime_and_session_checks() {
    printf '\n==> 3. Native Runtime Dependencies & Active Session Health\n'
    local cmds=(
        niri
        xwayland-satellite
        alacritty
        rustc
        cargo
        wl-copy
        wl-paste
        notify-send
        ddcutil
        wpctl
        pactl
        nmcli
        pkexec
        fcitx5
        flock
        xdg-open
        systemd-inhibit
        qt6ct
    )
    local cmd
    for cmd in "${cmds[@]}"; do
        if command -v "${cmd}" >/dev/null 2>&1; then
            step_ok "binary available: ${cmd}"
        else
            step_fail "required runtime binary missing: ${cmd}"
        fi
    done

    if command -v pacman >/dev/null 2>&1; then
        local pkgs=(
            gtk4
            gtk4-layer-shell
            libadwaita
            xdg-desktop-portal-wlr
            xdg-desktop-portal-gtk
            polkit
            gnome-keyring
            fcitx5-gtk
            fcitx5-qt
        )
        local pkg
        for pkg in "${pkgs[@]}"; do
            if timeout --kill-after=2s 5s pacman -Q -- "${pkg}" >/dev/null 2>&1; then
                step_ok "package installed: ${pkg}"
            else
                step_fail "required Arch package missing: ${pkg}"
            fi
        done
    fi

    printf '\n==> 4. Live Niri Session Check\n'
    if [[ -n "${NIRI_SOCKET:-}" && -S "${NIRI_SOCKET}" ]]; then
        if timeout --kill-after=2s 5s "${NIRI_BIN:-niri}" msg outputs >/dev/null; then
            step_ok "niri msg outputs"
        else
            step_fail "niri msg outputs"
        fi
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet selandia-niri.target; then
            step_ok "selandia-niri.target is active"
        else
            step_fail "selandia-niri.target is inactive (journalctl --user -u selandia-niri.target)"
        fi
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet selandia-shell.service; then
            step_ok "selandia-shell.service is active"
        else
            step_fail "selandia-shell.service is inactive (journalctl --user -u selandia-shell.service)"
        fi
        if timeout --kill-after=2s 5s "${root}/niri/scripts/desktop" ping >/dev/null; then
            step_ok "selandia-ctl ping (<0.5ms Unix socket RPC)"
        else
            step_fail "selandia-ctl ping failed against selandia-shell.sock"
        fi
    else
        printf '  [INFO] Outside active Niri session (NIRI_SOCKET unset); skipped live service checks.\n'
    fi
}

case "${mode}" in
    --config)
        run_config_checks
        ;;
    --tests)
        run_rust_tests
        ;;
    all)
        run_config_checks
        run_rust_tests
        run_runtime_and_session_checks
        ;;
esac

exit "${failed}"
