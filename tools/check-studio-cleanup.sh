#!/usr/bin/env bash
# Run only the mapped cache tests in a throwaway namespace. Both the data
# and the mount inside Trash are synthetic. No host cache is visible.
set -euo pipefail
umask 077

if [[ $0 != /fixture-check ]]; then
    cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
    [[ $EUID != 0 && $# -le 1 ]]
    if [[ $# == 1 ]]; then
        binary=$1
    else
        binary=$(cargo test --offline --locked -p niridesk-studio --lib --no-run \
            --message-format=json-render-diagnostics | jq -ers '
            [.[] | select(.reason == "compiler-artifact" and .profile.test and
               .target.name == "niridesk_studio" and .executable != null) | .executable] |
            if length == 1 then .[0] else error("Expected one Studio test binary") end')
    fi
    exec ./tools/lib/check-studio-session.sh cleanup "$binary"
fi

[[ $NIRIDESK_STUDIO_FIXTURE == cleanup && $PWD == /run/fixture &&
   -n ${OUTER_NET:-} && $(readlink /proc/self/ns/net) != "$OUTER_NET" &&
   $XDG_DATA_HOME == "$PWD/.local/share" &&
   $HOME/source -ef $XDG_DATA_HOME/Trash/files/mounted ]]
timeout --kill-after=3s 50s /studio 'cleaner_card::mapped_tests::' \
    --ignored --nocapture --test-threads=1 | tee results
grep -q 'test result: ok. 1 passed; 0 failed;' results
[[ $(<"$HOME/source/sentinel") == synthetic ]]
printf '%s\n' 'Verified explicit selection, stale reviews, cancellation and a same-device mount.'
