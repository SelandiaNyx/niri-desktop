#!/usr/bin/env bash
# Verify the real Studio gallery in an isolated, slow Broadway session.
# The only input from the checkout is the selected Studio binary. Test files,
# screenshots, sockets and logs live inside disposable mounts. No host GPU,
# desktop, login bus, user configuration or network connection is available.
set -euo pipefail
umask 077
ulimit -c 0
export PATH=/usr/bin:/bin LC_ALL=C

if [[ $0 != /gallery-test ]]; then
    cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
    [[ $EUID != 0 && $# -le 1 ]]
    for command in bwrap dbus-run-session gtk4-broadwayd pngfix timeout; do
        command -v "$command" >/dev/null || { printf 'Missing test tool %s\n' "$command" >&2; exit 1; }
    done
    target=${CARGO_TARGET_DIR:-target}/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}
    binary=${1:-${target}release/niridesk-studio}
    [[ -f $binary && -x $binary && ! -L $binary ]]
    args=(--unshare-all --die-with-parent --new-session --clearenv --hostname gallery
        --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --tmpfs /var --dir /sys
        --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib /lib64
        --symlink usr/bin /bin --symlink usr/bin /sbin --dir /etc
        --perms 0700 --dir /run/fixture --perms 0700 --dir "/run/user/$EUID"
        --setenv USER preview --setenv LOGNAME preview --setenv HOME /run/fixture
        --setenv XDG_RUNTIME_DIR "/run/user/$EUID" --setenv PATH /usr/bin:/bin
        --setenv DBUS_SYSTEM_BUS_ADDRESS unix:path=/run/no-system-bus
        --setenv LANG C.UTF-8 --setenv LC_ALL C.UTF-8 --setenv GTK_A11Y none
        --setenv GSETTINGS_BACKEND memory --setenv GIO_USE_VFS local
        --setenv OUTER_NET "$(readlink /proc/self/ns/net)"
        --ro-bind "$binary" /studio --ro-bind tools/check-studio-gallery.sh /gallery-test
        --chdir /run/fixture)
    for file in fonts ld.so.cache localtime os-release xdg/fontconfig; do
        if [[ -e /etc/$file ]]; then args+=(--ro-bind "/etc/$file" "/etc/$file"); fi
    done
    exec timeout --kill-after=5s 210s bwrap "${args[@]}" -- /bin/bash /gallery-test init
fi

[[ $EUID != 0 && -x /studio && $PWD == /run/fixture && $HOME == "$PWD" &&
   $XDG_RUNTIME_DIR == "/run/user/$EUID" && $(stat -c %a "$XDG_RUNTIME_DIR") == 700 &&
   -n ${OUTER_NET:-} && $(readlink /proc/self/ns/net) != "$OUTER_NET" &&
   ! -e /run/dbus/system_bus_socket && -z ${WAYLAND_DISPLAY:-} && -z ${DISPLAY:-} ]]
ulimit -f 16384
if [[ $1 == init ]]; then
    [[ ! -e /etc/passwd && ! -e /etc/group && -z ${DBUS_SESSION_BUS_ADDRESS:-} ]]
    printf 'root:x:0:0:root:/root:/bin/bash\npreview:x:%d:%d:Test:%s:/bin/bash\n' \
        "$EUID" "$(id -g)" "$HOME" >/etc/passwd
    printf 'root:x:0:\npreview:x:%d:\n' "$(id -g)" >/etc/group
    printf '%s\n' 'passwd: files' 'group: files' 'hosts: files' >/etc/nsswitch.conf
    export XDG_CONFIG_HOME="$HOME/.config" XDG_STATE_HOME="$HOME/.local/state"
    export XDG_CACHE_HOME="$HOME/.cache" XDG_DATA_HOME="$HOME/.local/share"
    mkdir -p "$XDG_CONFIG_HOME/niri" "$XDG_STATE_HOME/niridesk" "$XDG_CACHE_HOME" \
        "$XDG_DATA_HOME/applications"
    cat >session.conf <<EOF_BUS
<busconfig><type>session</type><listen>unix:path=$XDG_RUNTIME_DIR/bus</listen>
<auth>EXTERNAL</auth><policy context="default"><allow user="*"/><allow own="*"/>
<allow send_destination="*" eavesdrop="true"/><allow receive_sender="*" eavesdrop="true"/>
</policy></busconfig>
EOF_BUS
    exec dbus-run-session --config-file="$PWD/session.conf" -- /bin/bash /gallery-test run
fi
[[ $1 == run && $DBUS_SESSION_BUS_ADDRESS == "unix:path=$XDG_RUNTIME_DIR/bus"* ]]
display_pid=
watch_pid=
cleanup() {
    local pid
    for pid in "$watch_pid" "$display_pid"; do
        if [[ -n $pid ]]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
}
trap cleanup EXIT
gtk4-broadwayd --unixsocket="$XDG_RUNTIME_DIR/view" :7 >broadway.log 2>&1 &
display_pid=$!
export G_DEBUG=fatal-warnings GDK_BACKEND=broadway BROADWAY_DISPLAY=:7
for _ in {1..200}; do
    [[ -S $XDG_RUNTIME_DIR/view ]] && break
    kill -0 "$display_pid"
    sleep 0.02
done
[[ -S $XDG_RUNTIME_DIR/view ]]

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
