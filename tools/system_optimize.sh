#!/usr/bin/env bash
# Selandia Nyx · Safe Arch Package Cleanup & Experience Enhancer Helper
# Inspects superseded legacy desktop packages (Eww, Anyrun, SwayNC, Swaybg, Swayidle, Swaylock,
# Cliphist, Wlsunset, GTK3 Layer-Shell, and legacy tray tools) with reverse-dependency safety,
# and installs curated non-overlapping official Arch enhancers via full sync (pacman -Syu --needed).
set -euo pipefail

mode="dry-run"
execute=false

usage() {
    cat <<'HELP'
Usage: ./tools/system_optimize.sh [--dry-run|--cleanup|--install|--all] [--execute]

  --dry-run   Inspect and print exact sudo pacman commands without executing sudo (default)
  --cleanup   Target obsolete packages superseded by Native Rust Nyx Spatial Architecture
  --install   Target curated optional official Arch experience packages
  --all       Target both cleanup and optional experience packages
  --execute   Interactively invoke sudo pacman (never run unprompted without --execute)
HELP
}

for arg in "$@"; do
    case "$arg" in
        --all) mode="all" ;;
        --cleanup) mode="cleanup" ;;
        --install) mode="install" ;;
        --dry-run) execute=false ;;
        --execute) execute=true ;;
        -h|--help) usage; exit 0 ;;
        *) printf 'Unknown option: %s\n' "$arg" >&2; usage >&2; exit 2 ;;
    esac
done

if [[ "${mode}" == "dry-run" ]]; then
    mode="all"
fi

# Superseded by selandia-shell, selandia-studio, selandia-ctl, selandia-lock, and selandia-wayland
OBSOLETE_CANDIDATES=(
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
    fuzzel
    polkit-kde-agent
    blueman
    network-manager-applet
    pavucontrol
    pavucontrol-qt
    playerctl
    bluez-utils
    brightnessctl
    grim
    slurp
    hyprpicker
    nwg-displays
)

BOOST_PACKAGES=(
    power-profiles-daemon
    scx-scheds
    satty
    btop
    nvtop
    gpu-screen-recorder
    tesseract-data-chi_sim
    lsp-plugins-lv2
)

declare -A candidate_set=()
for pkg in "${OBSOLETE_CANDIDATES[@]}"; do
    if pacman -Q -- "${pkg}" >/dev/null 2>&1; then
        candidate_set["${pkg}"]=1
    fi
done

# Iteratively prune candidates still required by any installed package outside candidate_set.
changed=true
while "${changed}"; do
    changed=false
    for pkg in "${!candidate_set[@]}"; do
        req_line="$(LC_ALL=C pacman -Qi -- "${pkg}" | awk -F': ' '/^Required By/{print $2}')"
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
            printf '[retain] %s is still required by user applications: %s\n' "${pkg}" "${external_deps[*]}"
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
