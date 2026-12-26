#!/usr/bin/env bash
# NiriDesk Spatial Architecture · Zero-Python Verification & Diagnostics Gate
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

# Rule 1 & Rule 3 Permanent Regression Gate:
# Scans crates/*/src/**/*.rs to ensure zero 0-byte stub files, zero todo!()/unimplemented!()
# macros in production code, and zero hardcoded machine/user paths or connectors outside test
# modules, comments, self-test/monkey harnesses, and fixture files.

# shellcheck source=tools/lib/check-rust-guards.sh
source "${root}/tools/lib/check-rust-guards.sh"
# shellcheck source=tools/lib/check-rust-guards-extra.sh
source "${root}/tools/lib/check-rust-guards-extra.sh"
# shellcheck source=tools/lib/check-rust-guards-security.sh
source "${root}/tools/lib/check-rust-guards-security.sh"
# shellcheck source=tools/lib/check-rust-guards-security2.sh
source "${root}/tools/lib/check-rust-guards-security2.sh"
# shellcheck source=tools/lib/check-config-guards.sh
source "${root}/tools/lib/check-config-guards.sh"
# shellcheck source=tools/lib/check-config-suite.sh
source "${root}/tools/lib/check-config-suite.sh"

resolve_workspace_bin() {
    local name="$1"
    local cand
    for cand in "${root}/target/release/${name}" "${root}/target/debug/${name}" "${XDG_BIN_HOME:-$HOME/.local/bin}/${name}"; do
        if [[ -x "${cand}" ]]; then
            printf '%s' "${cand}"
            return 0
        fi
    done
    return 1
}

run_component_self_test() {
    local pkg="$1"
    local headless="${2:-false}"
    local bin_path=""
    if bin_path="$(resolve_workspace_bin "${pkg}")"; then
        local ok=false
        if [[ "${headless}" == "true" ]]; then
            timeout --kill-after=2s 30s env -u WAYLAND_DISPLAY -u DISPLAY "${bin_path}" --self-test && ok=true
        else
            timeout --kill-after=2s 30s "${bin_path}" --self-test && ok=true
        fi
        if "${ok}"; then
            step_ok "${pkg} --self-test (${bin_path#"${root}/"})"
        else
            step_fail "${pkg} --self-test (${bin_path#"${root}/"})"
        fi
    else
        local ok=false
        if [[ "${headless}" == "true" ]]; then
            ( cd -- "${root}" && timeout --kill-after=2s 60s env -u WAYLAND_DISPLAY -u DISPLAY cargo run --quiet -p "${pkg}" --offline -- --self-test ) && ok=true
        else
            ( cd -- "${root}" && timeout --kill-after=2s 60s cargo run --quiet -p "${pkg}" --offline -- --self-test ) && ok=true
        fi
        if "${ok}"; then
            step_ok "${pkg} --self-test (via cargo run)"
        else
            step_fail "${pkg} --self-test"
        fi
    fi
}

run_rust_tests() {
    printf '\n==> 2. Rust Workspace Clippy (-D warnings), Unit Tests & Component Self-Tests\n'
    if ! command -v cargo >/dev/null 2>&1; then
        step_fail "Missing cargo in PATH"
        return 1
    fi

    if ( cd -- "${root}" && cargo clippy --workspace --all-targets --offline -- -D warnings ); then
        step_ok "cargo clippy --workspace --all-targets --offline -- -D warnings"
    else
        step_fail "cargo clippy --workspace --all-targets --offline -- -D warnings"
    fi

    if ( cd -- "${root}" && cargo test --workspace --offline ); then
        step_ok "cargo test --workspace --offline"
    else
        step_fail "cargo test --workspace --offline"
    fi

    run_component_self_test "niridesk-lock" true
    run_component_self_test "niridesk-shell" false
    run_component_self_test "niridesk-wallpaperd" true
    run_component_self_test "niridesk-stage" true
    run_component_self_test "niridesk-greeter" true
    run_component_self_test "niridesk-capture" true
    run_component_self_test "niridesk-rgb" true

    if [[ -n "${WAYLAND_DISPLAY:-}" || -n "${DISPLAY:-}" ]]; then
        run_component_self_test "niridesk-studio" false
    else
        printf '  [SKIP] niridesk-studio --self-test (requires active WAYLAND_DISPLAY or DISPLAY)\n'
    fi
}

run_runtime_and_session_checks() {
    printf '\n==> 3. Native Runtime Dependencies & Active Session Health\n'
    local cmds=(
        niri
        xwayland-satellite
        alacritty
        curl
        rustc
        cargo
        wl-copy
        wl-paste
        notify-send
        tesseract
        wpctl
        pw-metadata
        pactl
        nmcli
        pkexec
        fcitx5
        fcitx5-configtool
        flock
        lsblk
        xdg-open
        xdg-mime
        systemd-inhibit
        systemd-run
        dbus-update-activation-environment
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

    if command -v ddcutil >/dev/null 2>&1; then
        step_ok "optional binary available: ddcutil (external monitor DDC/CI brightness)"
    else
        printf '  [INFO] Optional ddcutil CLI not installed (external DDC/CI brightness degrades gracefully; laptop sysfs backlight unaffected).\n'
    fi

    local capture_bin=""
    if [[ -x "${XDG_BIN_HOME:-$HOME/.local/bin}/niridesk-capture" ]]; then
        capture_bin="${XDG_BIN_HOME:-$HOME/.local/bin}/niridesk-capture"
    elif capture_bin="$(resolve_workspace_bin "niridesk-capture")"; then
        :
    elif capture_bin="$(command -v niridesk-capture 2>/dev/null || true)" && [[ -n "${capture_bin}" && -x "${capture_bin}" ]]; then
        :
    else
        capture_bin=""
    fi
    if [[ -n "${capture_bin}" ]]; then
        step_ok "binary available: niridesk-capture (${capture_bin#"${root}/"})"
    else
        step_fail "required native binary missing: niridesk-capture (checked ~/.local/bin, target/{release,debug}, PATH; run ./control.sh build)"
    fi

    if command -v pacman >/dev/null 2>&1; then
        local pkgs=(
            gtk4
            gtk4-layer-shell
            libadwaita
            mpv
            papirus-icon-theme
            xdg-desktop-portal-gtk
            polkit
            gnome-keyring
            fcitx5-gtk
            fcitx5-qt
            tesseract-data-eng
        )
        local pkg
        for pkg in "${pkgs[@]}"; do
            if timeout --kill-after=2s 5s pacman -Q -- "${pkg}" >/dev/null 2>&1; then
                step_ok "package installed: ${pkg}"
            else
                step_fail "required Arch package missing: ${pkg}"
            fi
        done
        if timeout --kill-after=2s 5s pacman -Q -- xdg-desktop-portal-gnome >/dev/null 2>&1; then
            step_ok "package installed: xdg-desktop-portal-gnome"
        elif timeout --kill-after=2s 5s pacman -Q -- xdg-desktop-portal-wlr >/dev/null 2>&1; then
            printf '  [INFO] Optional/recommended xdg-desktop-portal-gnome not installed (using wlr portal fallback; needed for per-window & dynamic screencast).\n'
        else
            step_fail "missing screencast portal backend (xdg-desktop-portal-gnome or xdg-desktop-portal-wlr)"
        fi
    fi

    printf '\n==> 4. Live Niri Session Check\n'
    if [[ -n "${NIRI_SOCKET:-}" && -S "${NIRI_SOCKET}" ]]; then
        if timeout --kill-after=2s 5s "${NIRI_BIN:-niri}" msg outputs >/dev/null; then
            step_ok "niri msg outputs"
        else
            step_fail "niri msg outputs"
        fi
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet niridesk-niri.target; then
            step_ok "niridesk-niri.target is active"
        else
            step_fail "niridesk-niri.target is inactive (journalctl --user -u niridesk-niri.target)"
        fi
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet niridesk-shell.service; then
            step_ok "niridesk-shell.service is active"
        else
            step_fail "niridesk-shell.service is inactive (journalctl --user -u niridesk-shell.service)"
        fi
        if timeout --kill-after=2s 5s "${root}/niri/scripts/desktop" ping >/dev/null; then
            step_ok "niridesk-ctl ping (<0.5ms Unix socket RPC)"
        else
            step_fail "niridesk-ctl ping failed against niridesk-shell.sock"
        fi
    else
        printf '  [INFO] Outside active Niri session (NIRI_SOCKET unset); skipped live service checks.\n'
    fi
}

case "${mode}" in
    --config)
        run_config_checks
        run_rust_guards_security
        run_rust_guards_security2
        ;;
    --tests)
        run_rust_tests
        ;;
    all)
        run_config_checks
        run_rust_guards_security
        run_rust_guards_security2
        run_rust_tests
        run_runtime_and_session_checks
        ;;
esac

exit "${failed}"
