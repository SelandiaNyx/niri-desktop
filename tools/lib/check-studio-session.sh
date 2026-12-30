#!/usr/bin/env bash
# Start a disposable Studio test session for one explicit suite and binary.
# No host home, real buses, GPU or login environment. The suite is mounted
# read-only and runs after the outer deadline and private display are active.
set -euo pipefail
umask 077
ulimit -c 0
export PATH=/usr/bin:/bin LC_ALL=C

if [[ $0 != /studio-test ]]; then
    cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."
    [[ $EUID != 0 && $# == 2 ]]
    case "$1" in
        gallery) suite=tools/check-studio-gallery.sh ;;
        cleanup) suite=tools/check-studio-cleanup.sh ;;
        rail) suite=tools/check-studio-rail.sh ;;
        wallpaper) suite=tools/check-studio-wallpaper.sh ;;
        *) exit 1 ;;
    esac
    for command in bwrap dbus-run-session gtk4-broadwayd timeout; do
        command -v "$command" >/dev/null || { printf 'Missing test tool %s\n' "$command" >&2; exit 1; }
    done
    binary=$2
    [[ -f $binary && -x $binary && ! -L $binary ]]
    args=(--unshare-all --die-with-parent --new-session --clearenv --hostname studio-test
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
        --setenv NIRIDESK_STUDIO_FIXTURE "$1" --ro-bind "$binary" /studio
        --ro-bind tools/lib/check-studio-session.sh /studio-test --ro-bind "$suite" /fixture-check
        --chdir /run/fixture)
    for file in fonts ld.so.cache localtime os-release xdg/fontconfig; do
        if [[ -e /etc/$file ]]; then args+=(--ro-bind "/etc/$file" "/etc/$file"); fi
    done
    exec timeout --kill-after=5s 210s bwrap "${args[@]}" -- /bin/bash /studio-test init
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
    if [[ $NIRIDESK_STUDIO_FIXTURE == cleanup ]]; then
        # A same-device bind mount defeats a st_dev-only boundary. Create it
        # inside the disposable namespace, before launching the private buses.
        mkdir -p "$HOME/source" "$XDG_DATA_HOME/Trash/files/mounted" "$XDG_DATA_HOME/Trash/info"
        printf 'synthetic\n' >"$HOME/source/sentinel"
        exec bwrap --die-with-parent --unshare-all --bind / / --proc /proc --dev /dev \
            --bind "$HOME/source" "$XDG_DATA_HOME/Trash/files/mounted" -- /bin/bash /studio-test session
    fi
fi
if [[ $1 == session || $1 == init ]]; then
    exec dbus-run-session --config-file="$PWD/session.conf" -- /bin/bash /studio-test run
fi
[[ $1 == run && $DBUS_SESSION_BUS_ADDRESS == "unix:path=$XDG_RUNTIME_DIR/bus"* ]]
display_pid=
cleanup() {
    if [[ -n $display_pid ]]; then
        kill "$display_pid" 2>/dev/null || true
        wait "$display_pid" 2>/dev/null || true
    fi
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

/bin/bash /fixture-check
