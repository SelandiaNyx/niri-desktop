#!/usr/bin/env bash
# Selandia Niri · Safe Arch Package Cleanup & Recommended Package Installer
# Safely removes packages superseded by Niri 26.04 / native Control Center
# (verifying zero reverse dependencies first) and installs curated non-overlapping
# official Arch packages via full sync (`pacman -Syu --needed`, never `-Sy`).
set -euo pipefail

mode="all"
dry_run=false

usage() {
    cat <<'HELP'
Usage: ./tools/system_optimize.sh [--all|--cleanup|--install] [--dry-run]

  --all       Remove superseded redundant packages and install recommended enhancers (default)
  --cleanup   Only uninstall redundant packages superseded by Niri / Control Center
  --install   Only install curated non-overlapping official Arch experience packages
  --dry-run   Print planned pacman transactions without modifying the system
HELP
}

for arg in "$@"; do
    case "$arg" in
        --all) mode="all" ;;
        --cleanup) mode="cleanup" ;;
        --install) mode="install" ;;
        --dry-run) dry_run=true ;;
        -h|--help) usage; exit 0 ;;
        *) printf 'Unknown option: %s\n' "$arg" >&2; usage >&2; exit 2 ;;
    esac
done

REDUNDANT_CANDIDATES=(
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
    networkmanager
    bluez
    scx-scheds
    satty
    btop
    gpu-screen-recorder
    tesseract-data-chi_sim
    lsp-plugins-lv2
)

to_remove=()
for pkg in "${REDUNDANT_CANDIDATES[@]}"; do
    if pacman -Q -- "$pkg" >/dev/null 2>&1; then
        req=$(LC_ALL=C pacman -Qi -- "$pkg" | awk -F': ' '/^Required By/{print $2}')
        if [[ "$req" == "None" ]]; then
            to_remove+=("$pkg")
        else
            printf '[skip] %s is still required by: %s\n' "$pkg" "$req"
        fi
    fi
done

to_install=()
for pkg in "${BOOST_PACKAGES[@]}"; do
    if ! pacman -Q -- "$pkg" >/dev/null 2>&1; then
        to_install+=("$pkg")
    fi
done

if [[ "$mode" == "all" || "$mode" == "cleanup" ]]; then
    if ((${#to_remove[@]})); then
        printf '==> Redundant packages to remove (%d): %s\n' "${#to_remove[@]}" "${to_remove[*]}"
        if ! "$dry_run"; then
            # Use -Rn (NEVER -Rns) so core daemons installed --asdeps (e.g. networkmanager, bluez) are never cascade-removed.
            sudo pacman -Rn -- "${to_remove[@]}"
        fi
    else
        printf '==> No redundant packages installed.\n'
    fi
fi

if [[ "$mode" == "all" || "$mode" == "install" ]]; then
    if ((${#to_install[@]})); then
        printf '==> Essential & experience-boost packages to install (%d): %s\n' "${#to_install[@]}" "${to_install[*]}"
        if ! "$dry_run"; then
            sudo pacman -Syu --needed --asexplicit -- "${to_install[@]}"
        fi
    else
        printf '==> All recommended experience-boost packages are already installed.\n'
    fi
fi

if "$dry_run"; then
    printf '\n[dry-run] Complete; no system changes were made.\n'
fi
