#!/usr/bin/env bash
# Release metadata, portable payload, and checksum-bound Arch source/binary recipes.
# Only a matching tag push may be marked publishable. Dispatches always build local
# artifacts. No publication, secret handling or privilege escalation occurs here.
# Both archives take reference files from the committed tree, never a live desktop.
set -euo pipefail
export LC_ALL=C
repo="$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/.."
repo="$(cd -- "${repo}" && pwd -P)"

release_version_check() {
    local version="$1" number='(0|[1-9][0-9]*)' part='[0-9A-Za-z]+([.-][0-9A-Za-z]+)*'
    local pattern="^${number}\.${number}\.${number}(-${part})?(\+${part})?$"
    [[ ${#version} -le 80 && "${version}" =~ ${pattern} ]] ||
        { printf 'Expected a version like 1.2.3 or 1.2.3-rc.1, without a leading v.\n' >&2; return 1; }
}

release_metadata() {
    local version tag workspace commit epoch publish=false
    workspace="$(awk -F'"' '
        /^\[workspace.package\]$/ { section = 1; next }
        /^\[/ { section = 0 }
        section && /^version[[:space:]]*=/ { print $2; exit }
    ' "${repo}/Cargo.toml")"
    release_version_check "${workspace}"
    case "${GITHUB_EVENT_NAME:?}" in
        push)
            [[ "${GITHUB_REF_TYPE:?}" == tag && "${GITHUB_REF_NAME:?}" == "v${workspace}" ]] ||
                { printf 'Push must be a tag matching the Cargo workspace version.\n' >&2; return 1; }
            version="${workspace}"
            publish=true ;;
        workflow_dispatch)
            # Even a manually selected tag is a preview build without signing or publication.
            version="${RELEASE_VERSION_INPUT:-${workspace}}" ;;
        *) return 1 ;;
    esac
    release_version_check "${version}"
    tag="v${version}"
    [[ "${GITHUB_SHA:?}" =~ ^[0-9a-f]{40}([0-9a-f]{24})?$ ]] || return 1
    commit="$(git -C "${repo}" rev-parse --verify "${GITHUB_SHA}^{commit}")"
    [[ "$(git -C "${repo}" rev-parse --verify HEAD)" == "${commit}" ]] || return 1
    if "${publish}"; then
        [[ "$(git -C "${repo}" rev-parse --verify "refs/tags/${tag}^{commit}")" == "${commit}" ]] || return 1
    fi
    epoch="$(git -C "${repo}" log -1 --format=%ct "${commit}" --)"
    [[ "${epoch}" =~ ^[0-9]+$ ]] || return 1
    printf 'version=%s\ntag=%s\npublish=%s\n' "${version}" "${tag}" "${publish}" >> "${GITHUB_OUTPUT:?}"
    printf 'SOURCE_DATE_EPOCH=%s\n' "${epoch}" >> "${GITHUB_ENV:?}"
}

release_archives() {
    local version="$1" output="$2" work name prefix asset
    release_version_check "${version}"
    [[ "${SOURCE_DATE_EPOCH:?}" =~ ^[0-9]+$ && "${output}" == /* && ! -e "${output}" && ! -L "${output}" ]] || return 1
    mkdir -- "${output}"
    name="niridesk-${version}"
    prefix="${name}-x86_64"
    work="$(mktemp -d -- "${output}/.archives.XXXXXXXX")"
    local files=(Cargo.toml Cargo.lock ':(glob)crates/*/Cargo.toml' ':(glob)crates/**/*.rs'
        packaging/assets.list packaging/stage.sh)
    while IFS= read -r asset || [[ -n "${asset}" ]]; do
        [[ -n "${asset}" && "${asset}" != \#* ]] || continue
        [[ "${asset}" =~ ^[a-zA-Z0-9/_.-]+$ && "${asset}" != /* && "${asset}" != *..* ]] || return 1
        files+=("${asset}")
    done < "${repo}/packaging/assets.list"
    # The same archive drives source builds and portable staging. Local theme
    # reloads, ignored display files and extra tools cannot enter either artifact.
    git -C "${repo}" archive --format=tar.gz --prefix="${name}/" --output="${output}/${name}-source.tar.gz" \
        HEAD -- "${files[@]}"
    tar -xzf "${output}/${name}-source.tar.gz" -C "${work}" -- "${name}"
    bash "${work}/${name}/packaging/stage.sh" "${work}/${name}" "${repo}/target/release" "${work}/${prefix}"
    tar --sort=name --mtime="@${SOURCE_DATE_EPOCH}" --owner=0 --group=0 --numeric-owner \
        -C "${work}" -cf - -- "${prefix}" | zstd -q -19 -T2 -o "${output}/${prefix}.tar.zst"
    rm -rf -- "${work}"
}

release_recipes() {
    local version="$1" artifacts="$2" work="$3" flavor template archive hash out
    release_version_check "${version}"
    [[ "${artifacts}" == /* && "${work}" == /* && -d "${work}" && ! -L "${work}" ]] || return 1
    for flavor in niridesk niridesk-bin; do
        case "${flavor}" in
            niridesk)
                template="${repo}/packaging/arch/niridesk"
                archive="${artifacts}/niridesk-${version}-source.tar.gz" ;;
            niridesk-bin)
                template="${repo}/packaging/aur/niridesk-bin"
                archive="${artifacts}/niridesk-${version}-x86_64.tar.zst" ;;
        esac
        [[ -s "${archive}" && -f "${archive}" && ! -L "${archive}" ]] || return 1
        hash="$(sha256sum < "${archive}")"
        hash="${hash%% *}"
        out="${work}/${flavor}"
        mkdir -- "${out}"
        sed -e "s|^pkgver=.*|pkgver=${version//-/_}|" \
            -e "s|^sha256sums=.*|sha256sums=('${hash}')|" \
            -- "${template}/PKGBUILD" > "${out}/PKGBUILD"
        grep -Fxq -- "sha256sums=('${hash}')" "${out}/PKGBUILD"
        grep -Fxq -- "pkgver=${version//-/_}" "${out}/PKGBUILD"
        bash -n "${out}/PKGBUILD"
        cp -- "${template}/niridesk.install" "${out}/"
        # makepkg finds the local file by the URL basename, so the published
        # recipe and the actual build use exactly the same source and checksum.
        cp -- "${archive}" "${out}/"
    done
}

case "${1:-}" in
    metadata) release_metadata ;;
    archives) release_archives "${2:?version}" "${3:?artifact directory}" ;;
    recipes) release_recipes "${2:?version}" "${3:?artifact directory}" "${4:?output directory}" ;;
    *) printf 'Usage: %s metadata | archives VERSION DIR | recipes VERSION DIR OUTPUT\n' "$0" >&2; exit 2 ;;
esac
