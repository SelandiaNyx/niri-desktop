#!/usr/bin/env bash
# NiriDesk · Zero-Python Compatibility Installer Entrypoint
# Forwards cleanly to ./control.sh (`install` by default).
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
forward_args=()
has_action=false
explicit_packages=false
skip_packages=false
is_uninstall=false
in_bootstrap=false

for arg in "$@"; do
    if "${in_bootstrap}"; then
        forward_args+=("${arg}")
        continue
    fi
    case "${arg}" in
        bootstrap)
            has_action=true
            in_bootstrap=true
            forward_args+=("${arg}")
            ;;
        --packages)
            explicit_packages=true
            ;;
        --no-packages)
            skip_packages=true
            forward_args+=("${arg}")
            ;;
        --uninstall)
            is_uninstall=true
            has_action=true
            forward_args+=("uninstall")
            ;;
        install|build|update|repair|uninstall|status|doctor|check|print-sudo-cleanup|print-cutover|clean-cache)
            has_action=true
            [[ "${arg}" != "uninstall" ]] || is_uninstall=true
            forward_args+=("${arg}")
            ;;
        *)
            forward_args+=("${arg}")
            ;;
    esac
done

if "${explicit_packages}" && { "${skip_packages}" || "${is_uninstall}"; }; then
    printf 'Conflicting options: --packages cannot be combined with --no-packages or uninstall.\n' >&2
    exit 2
fi

if "${explicit_packages}"; then
    printf 'Note: ./control.sh install audits packages.txt automatically before building.\n'
fi

if ! "${has_action}"; then
    forward_args=("install" "${forward_args[@]}")
fi

exec -- "${root}/control.sh" "${forward_args[@]}"
