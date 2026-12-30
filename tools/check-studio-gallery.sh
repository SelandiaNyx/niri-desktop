#!/usr/bin/env bash
# Verify the real Studio gallery in an isolated, slow Broadway session.
# The only input from the checkout is the selected Studio binary. Test files,
# screenshots, sockets and logs live inside disposable mounts. No host GPU,
# desktop, login bus, user configuration or network connection is available.
set -euo pipefail
umask 077
ulimit -c 0
export PATH=/usr/bin:/bin LC_ALL=C

if [[ $0 != /fixture-check ]]; then
    cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
    [[ $EUID != 0 && $# -le 1 ]]
    command -v pngfix >/dev/null || { printf '%s\n' 'Missing test tool pngfix' >&2; exit 1; }
    target=${CARGO_TARGET_DIR:-target}/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}
    exec ./tools/lib/check-studio-session.sh gallery "${1:-${target}release/niridesk-studio}"
fi
[[ $NIRIDESK_STUDIO_FIXTURE == gallery && $PWD == /run/fixture &&
   -n ${OUTER_NET:-} && $(readlink /proc/self/ns/net) != "$OUTER_NET" ]]
watch_pid=
cleanup() {
    if [[ -n $watch_pid ]]; then
        kill "$watch_pid" 2>/dev/null || true
        wait "$watch_pid" 2>/dev/null || true
    fi
}
trap cleanup EXIT

# Include an actual application launch entry and individual state documents.
# Use an explicit positive control so a dead watcher cannot pass the audit.
state=("$XDG_STATE_HOME"/niridesk/{language,appearance,wallpaper,performance,power,night-light,notifications,applications,app-settings}.json)
for file in "${state[@]}"; do printf '{"fixture":"private"}\n' >"$file"; done
printf '// private\n' >"$XDG_CONFIG_HOME/niri/config.kdl"
printf '[Desktop Entry]\nType=Application\nName=Private\nExec=/usr/bin/false\n' >"$XDG_DATA_HOME/applications/demo.desktop"
files=("${state[@]}" "$XDG_CONFIG_HOME/niri/config.kdl" "$XDG_DATA_HOME/applications/demo.desktop")
sha256sum -- "${files[@]}" >before
if command -v inotifywait >/dev/null; then
    inotifywait -m -e open,access,modify,delete_self,move_self --format '%w %e' \
        -- "${files[@]}" >events 2>watch.log &
    watch_pid=$!
    for _ in {1..200}; do
        grep -q 'Watches established' watch.log && break
        kill -0 "$watch_pid"
        sleep 0.02
    done
    grep -q 'Watches established' watch.log
else
    printf '%s\n' '[SKIP] inotifywait is unavailable. Checking file contents only.' >&2
fi
gallery="./example %&\$\\' "
timeout --kill-after=2s 150s /studio --render-screenshots="$gallery"
if [[ -n $watch_pid ]]; then
    kill -0 "$watch_pid"
    [[ ! -s events ]]
    cat "$XDG_STATE_HOME/niridesk/wallpaper.json" >/dev/null
    for _ in {1..100}; do
        grep -q 'wallpaper.json ACCESS' events && break
        sleep 0.01
    done
    grep -q 'wallpaper.json ACCESS' events
    kill "$watch_pid"
    wait "$watch_pid" || true
    watch_pid=
    [[ $(wc -l <events) == 2 ]]
    printf '%s\n' 'No monitored application or state file was accessed during export.'
fi
sha256sum --check --quiet before
[[ $(stat -c %a -- "$gallery") == 700 ]]
shots=("$gallery"/studio-*.png)
[[ ${#shots[@]} == 28 ]]
for file in "${shots[@]}"; do
    [[ -f $file && ! -L $file && $(stat -c %a -- "$file") == 600 ]]
done
timeout --kill-after=2s 15s pngfix "${shots[@]}" >decode.log
sha256sum -- "${shots[@]}" >hashes
[[ $(cut -d ' ' -f1 hashes | sort -u | wc -l) == 28 ]]
ln -s -- "$gallery" alias
for path in "$gallery" alias/other; do
    status=0
    timeout --kill-after=2s 10s /studio --render-screenshots "$path" >refused.log 2>&1 || status=$?
    [[ $status == 1 && ! -e $gallery/other ]]
done
sha256sum --check --quiet hashes
printf '%s\n' 'Verified 28 distinct bilingual PNGs and safe refusal of conflicts and symlinks.'
