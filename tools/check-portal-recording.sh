#!/usr/bin/env bash
# Exercise explicit window/monitor grants, denial and revocation. Only an
# ephemeral private bus and synthetic red source are visible. No login media,
# inherited desktop session, real camera, GPU or network can be used.
set -euo pipefail
umask 077
ulimit -c 0
export LC_ALL=C
if [[ $0 != /record-test ]]; then
    cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
    [[ $EUID != 0 && $# -le 1 ]]
    if [[ $# == 1 ]]; then
        binary=$1
    else
        binary=$(timeout -k 15 1200 cargo test --offline --locked -p niridesk-capture --lib --no-run \
            --message-format=json-render-diagnostics | jq -ers '
            [.[] | select(.reason == "compiler-artifact" and .profile.test and
               .target.name == "niridesk_capture" and .executable != null) | .executable] |
            if length == 1 then .[0] else error("Expected one recorder test binary") end')
    fi
    [[ -f $binary && -x $binary && ! -L $binary ]]
    args=(--unshare-all --die-with-parent --new-session --clearenv --hostname record-test
        --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --tmpfs /var --dir /sys
        --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib /lib64
        --symlink usr/bin /bin --symlink usr/bin /sbin --dir /etc
        --perms 0700 --dir /run/fixture --perms 0700 --dir "/run/user/$EUID"
        --setenv USER preview --setenv LOGNAME preview --setenv HOME /run/fixture
        --setenv XDG_RUNTIME_DIR "/run/user/$EUID" --setenv PATH /usr/bin:/bin
        --setenv DBUS_SYSTEM_BUS_ADDRESS unix:path=/run/no-system-bus
        --setenv LANG C.UTF-8 --setenv GTK_A11Y none --setenv GSETTINGS_BACKEND memory
        --setenv OUTER_NET "$(readlink /proc/self/ns/net)"
        --setenv ND_PRIVATE_RECORD_TEST synthetic --ro-bind "$binary" /recorder
        --ro-bind tools/check-portal-recording.sh /record-test --chdir /run/fixture)
    exec timeout -k 3 90 bwrap "${args[@]}" -- /bin/bash /record-test init
fi
[[ $EUID != 0 && -x /recorder && $PWD == /run/fixture && $HOME == "$PWD" &&
   $XDG_RUNTIME_DIR == "/run/user/$EUID" && $(stat -c %a "$XDG_RUNTIME_DIR") == 700 &&
   -n ${OUTER_NET:-} && $(readlink /proc/self/ns/net) != "$OUTER_NET" &&
   ! -e /dev/dri && ! -e /dev/video0 && ! -e /run/dbus/system_bus_socket &&
   -z ${WAYLAND_DISPLAY:-} && -z ${DISPLAY:-} ]]
ulimit -f 16384
if [[ $1 == init ]]; then
    [[ ! -e /etc/passwd && ! -e /etc/group && -z ${DBUS_SESSION_BUS_ADDRESS:-} ]]
    printf 'root:x:0:0:root:/root:/bin/bash\npreview:x:%d:%d:Test:%s:/bin/bash\n' \
        "$EUID" "$(id -g)" "$HOME" >/etc/passwd
    printf 'root:x:0:\npreview:x:%d:\n' "$(id -g)" >/etc/group
    cat >session.conf <<EOF_BUS
<busconfig><type>session</type><listen>unix:path=$XDG_RUNTIME_DIR/bus</listen>
<auth>EXTERNAL</auth><policy context="default"><allow user="*"/><allow own="*"/>
<allow send_destination="*"/><allow receive_sender="*"/>
</policy></busconfig>
EOF_BUS
    exec dbus-run-session --config-file="$PWD/session.conf" -- /bin/bash /record-test run
fi
[[ $1 == run && $DBUS_SESSION_BUS_ADDRESS == "unix:path=$XDG_RUNTIME_DIR/bus"* ]]
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
timeout -k 1 8 gst-inspect-1.0 pipewiresink >/dev/null
p=
wp=
gst=
cleanup() {
    local rc=$? result pid
    trap - EXIT
    for pid in "$gst" "$wp" "$p"; do
        [[ -n $pid ]] || continue
        kill -s TERM "$pid" || rc=1
        result=0
        wait "$pid" || result=$?
        if [[ $result != 0 && $result != 143 ]]; then rc=1; fi
    done
    if ((rc != 0)); then tail -n 12 -- ./*.log >&2 || true; fi
    exit "$rc"
}
trap cleanup EXIT
pipewire >pipewire.log 2>&1 &
p=$!
for _ in {1..120}; do
    kill -0 "$p"
    [[ -S $XDG_RUNTIME_DIR/pipewire-0 ]] && break
    sleep 0.05
done
[[ -S $XDG_RUNTIME_DIR/pipewire-0 ]]
wireplumber >manager.log 2>&1 &
wp=$!
gst-launch-1.0 -q videotestsrc is-live=true pattern=red '!' \
    video/x-raw,format=BGRx,width=320,height=240,framerate=25/1 '!' \
    pipewiresink mode=provide client-name=nd_mock \
    stream-properties='props,node.name=nd_mock,media.class=Video/Source' >source.log 2>&1 &
gst=$!
for _ in {1..60}; do
    kill -0 "$gst" "$wp"
    timeout -k 1 3 pw-dump >dump
    if jq -e 'any(.[]; .info.props."node.name"=="nd_mock") and
        any(.[]; .info.props."application.name"=="WirePlumber")' dump >/dev/null; then
        break
    fi
    sleep 0.08
done
read -r TEST_NODE TEST_SERIAL < <(jq -r '
  .[]|select(.type=="PipeWire:Interface:Node" and .info.props."node.name"=="nd_mock")
  |[.id,.info.props."object.serial"]|@tsv' dump)
export TEST_NODE TEST_SERIAL
timeout -k 2 35 /recorder --ignored --exact recorder::portal::live_tests::authorized_video \
    --nocapture --test-threads=1 | tee results
grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' results
for kind in Window Monitor Replaced; do
    video="$XDG_RUNTIME_DIR/$kind.mp4"
    [[ -s "$video" && -f "$video" && ! -L "$video" && $(stat -c %a "$video") == 600 ]]
    info=$(timeout -k 1 8 ffprobe -hide_banner -v error -select_streams v:0 -count_frames -show_entries stream=width,height,nb_read_frames,codec_name -of csv=p=0 "$video")
    [[ $info =~ ^h264,320,240,([0-9]+)$ && ${BASH_REMATCH[1]} -gt 2 ]]
    timeout -k 1 8 ffmpeg -nostdin -v error -xerror -i "$video" -vf scale=1:1 -pix_fmt rgb24 -frames:v 100 -f rawvideo pipe:1 |od -v -An -tu1 -w3 | awk -v frames="${BASH_REMATCH[1]}" 'NF != 3 || $1 < 245 || $2>10 || $3>10{bad=1} END{exit bad || NR!=frames}'
    printf '%s %s verified\n' "$kind" "$info"
done
