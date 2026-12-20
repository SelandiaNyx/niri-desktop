#!/usr/bin/env bash
# NiriDesk · Safe Arch Package Cleanup & Experience Enhancer Helper
# Inspects superseded legacy desktop packages (Eww, Anyrun, SwayNC, Swaybg, Swayidle, Swaylock,
# Cliphist, Wlsunset, GTK3 Layer-Shell, and legacy tray tools) with reverse-dependency safety,
# and installs curated non-overlapping official Arch enhancers via full sync (pacman -Syu --needed).
set -euo pipefail

mode="dry-run"
execute=false
porcelain_cleanup=false

usage() {
    cat <<'HELP'
Usage: ./tools/system_optimize.sh [--dry-run|--cleanup|--install|--all|--porcelain-cleanup] [--execute]

  --dry-run            Inspect and print exact sudo pacman commands without executing sudo (default)
  --cleanup            Target obsolete packages superseded by Native Rust NiriDesk Spatial Architecture
  --install            Target curated optional official Arch experience packages
  --all                Target both cleanup and optional experience packages
  --porcelain-cleanup  Print machine-readable TSV cleanup records (REMOVE/RETAIN/FALLBACK) without sudo
  --execute            Interactively invoke sudo pacman (never run unprompted without --execute)
HELP
}

for arg in "$@"; do
    case "$arg" in
        --all) mode="all" ;;
        --cleanup) mode="cleanup" ;;
        --install) mode="install" ;;
        --porcelain-cleanup)
            mode="cleanup"
            porcelain_cleanup=true
            ;;
        --dry-run) execute=false ;;
        --execute)
            execute=true
            ;;
        -h|--help) usage; exit 0 ;;
        *) printf 'Unknown option: %s\n' "$arg" >&2; usage >&2; exit 2 ;;
    esac
done

if "${porcelain_cleanup}"; then
    if "${execute}"; then
        printf 'Conflicting options: --porcelain-cleanup cannot be combined with --execute.\n' >&2
        exit 2
    fi
    if [[ "${mode}" != "cleanup" ]]; then
        printf 'Conflicting options: --porcelain-cleanup cannot be combined with --install or --all.\n' >&2
        exit 2
    fi
fi

if [[ "${mode}" == "dry-run" ]]; then
    mode="all"
fi

if ! command -v pacman >/dev/null 2>&1; then
    if ! "${porcelain_cleanup}"; then
        printf 'pacman not found; skipping Arch package inspection.\n'
    fi
    exit 0
fi

# Superseded by niridesk-shell, niridesk-studio, niridesk-ctl, niridesk-lock, and niridesk-wayland.
# Note: `bluez-utils` (`bluetoothctl`) and `brightnessctl` (laptop backlight fallback) are actively used by
# bootstrap/Studio and are NOT obsolete. `grim`/`slurp`/`satty` are optional legacy capture/annotation
# fallbacks when native `niridesk-capture` is absent; `swaylock` is tracked separately as an emergency lock fallback.
OBSOLETE_CANDIDATES=(
    eww
    gtk-layer-shell
    anyrun
    swaync
    swaybg
    swayidle
    cliphist
    wlsunset
    python-gobject
    python-cairo
    gtk3
    fuzzel
    polkit-kde-agent
    blueman
    network-manager-applet
    pavucontrol
    pavucontrol-qt
    playerctl
    hyprpicker
    nwg-displays
)

FALLBACK_CANDIDATES=(
    swaylock
)

# Optional official Arch enhancers (`satty`: legacy annotation fallback; `lsp-plugins-lv2`: optional PipeWire/EasyEffects EQ).
BOOST_PACKAGES=(
    power-profiles-daemon
    scx-scheds
    satty
    btop
    nvtop
    gpu-screen-recorder
    tesseract
    tesseract-data-eng
    tesseract-data-chi_sim
    xdg-desktop-portal-gnome
    lsp-plugins-lv2
)

declare -A candidate_set=()
for pkg in "${OBSOLETE_CANDIDATES[@]}"; do
    if pacman -Q -- "${pkg}" >/dev/null 2>&1; then
        candidate_set["${pkg}"]=1
    fi
done

retained_notes=()
# Iteratively prune candidates still required by any installed package outside candidate_set.
changed=true
while "${changed}"; do
    changed=false
    (( ${#candidate_set[@]} > 0 )) || break
    for pkg in "${!candidate_set[@]}"; do
        pkg_info="$(LC_ALL=C pacman -Qi -- "${pkg}" 2>/dev/null || true)"
        [[ -n "${pkg_info}" ]] || continue
        req_line="$(LC_ALL=C awk -F': ' '/^Required By/{print $2; exit}' <<< "${pkg_info}")"
        if [[ -z "${req_line}" || "${req_line}" == "None" ]]; then
            continue
        fi
        read -r -a reqs <<< "${req_line}"
        external_deps=()
        for dep in "${reqs[@]}"; do
            if [[ -z "${candidate_set[${dep}]+present}" ]]; then
                external_deps+=("${dep}")
            fi
        done
        if (( ${#external_deps[@]} > 0 )); then
            retained_notes+=("${pkg}"$'\t'"${external_deps[*]}")
            unset "candidate_set[${pkg}]"
            changed=true
        fi
    done
done

to_remove=()
for pkg in "${OBSOLETE_CANDIDATES[@]}"; do
    if [[ -n "${candidate_set[${pkg}]+present}" ]]; then
        to_remove+=("${pkg}")
    fi
done

fallback_installed=()
for pkg in "${FALLBACK_CANDIDATES[@]}"; do
    if pacman -Q -- "${pkg}" >/dev/null 2>&1; then
        fallback_installed+=("${pkg}")
    fi
done

if "${porcelain_cleanup}"; then
    for pkg in "${to_remove[@]}"; do
        printf 'REMOVE\t%s\n' "${pkg}"
    done
    for note in "${retained_notes[@]}"; do
        printf 'RETAIN\t%s\n' "${note}"
    done
    for pkg in "${fallback_installed[@]}"; do
        printf 'FALLBACK\t%s\n' "${pkg}"
    done
    exit 0
fi

for note in "${retained_notes[@]}"; do
    pkg="${note%%$'\t'*}"
    deps="${note#*$'\t'}"
    printf '[retain] %s is still required by user applications: %s\n' "${pkg}" "${deps}"
done
for pkg in "${fallback_installed[@]}"; do
    printf '[fallback] %s is kept as emergency lock fallback for niridesk-ctl (remove manually only after verifying niridesk-lock)\n' "${pkg}"
done

to_install=()
for pkg in "${BOOST_PACKAGES[@]}"; do
    if ! pacman -Q -- "${pkg}" >/dev/null 2>&1; then
        to_install+=("${pkg}")
    fi
done

if [[ "${mode}" == "all" || "${mode}" == "cleanup" ]]; then
    if (( ${#to_remove[@]} > 0 )); then
        printf '==> Superseded packages safe to remove (%d):\n' "${#to_remove[@]}"
        printf '    sudo pacman -Rn -- %s\n' "${to_remove[*]}"
        if "${execute}"; then
            # Always use -Rn (NEVER -Rns) so core daemons installed --asdeps are never cascade-removed.
            sudo pacman -Rn -- "${to_remove[@]}"
        fi
    else
        printf '==> No superseded packages remaining.\n'
    fi
fi

if [[ "${mode}" == "all" || "${mode}" == "install" ]]; then
    if (( ${#to_install[@]} > 0 )); then
        printf '==> Optional official Arch experience enhancers available (%d):\n' "${#to_install[@]}"
        printf '    sudo pacman -Syu --needed --asexplicit -- %s\n' "${to_install[*]}"
        if "${execute}"; then
            sudo pacman -Syu --needed --asexplicit -- "${to_install[@]}"
        fi
    else
        printf '==> All optional official Arch experience enhancers are already installed.\n'
    fi
fi

if ! "${execute}"; then
    printf '\n[preview] No sudo executed. Pass --execute in an interactive terminal to apply.\n'
fi
