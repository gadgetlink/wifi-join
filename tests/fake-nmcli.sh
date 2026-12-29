#!/bin/sh
# Stand-in for nmcli. Tests start it through a symlink; the directory of the
# symlink holds its state:
#
#   networks       output of the SIGNAL,SSID,SECURITY list
#   active         output of the ACTIVE,SSID list
#   correct        the passwd-file line the network accepts
#   up-error       makes "connection up" fail with this text
#   profiles/UUID  details of a saved profile
#   secrets/UUID   its saved passwd-file line
#
# It records all calls in "args" (one <argument> after the other, one call per
# line) and everything read from standard input in "stdin".

dir=$(dirname "$0")
[ "$LC_ALL" = C ] || { echo "LC_ALL must be C" >&2; exit 99; }
# One single write, because "monitor" and "up" run at the same time.
call=$(printf '<%s>' "$@")
printf '%s\n' "$call" >>"$dir/args"

need_authentication() {
    echo "wlan0: connecting (need authentication)" >>"$dir/events"
}

fail() {
    echo "Error: Connection activation failed: $1" >&2
    exit 4
}

up() {
    [ -e "$dir/up-error" ] && fail "$(cat "$dir/up-error")"
    saved=$(cat "$dir/secrets/$1" 2>/dev/null)
    given=
    if [ "$2 $3" = "passwd-file /dev/stdin" ]; then
        given=$(cat)
        printf '%s\n' "$given" >>"$dir/stdin"
    fi
    need_authentication
    if [ -n "$saved" ]; then
        [ "$saved" = "$(cat "$dir/correct")" ] && exit 0
        need_authentication
        need_authentication
    fi
    if [ -z "$given" ]; then
        echo "Warning: password for '802-11-wireless-security.psk' not given in 'passwd-file' and nmcli cannot ask without '--ask' option." >&2
        # The desktop's own password dialog would be open now.
    else
        printf '%s\n' "$given" >"$dir/secrets/$1"
        [ "$given" = "$(cat "$dir/correct")" ] && exit 0
    fi
    # Like the real one, keep trying. The limit only protects the tests.
    for _ in $(seq 200); do
        [ -e "$dir/down" ] && fail "Disconnected by user"
        [ -n "$given" ] && need_authentication
        sleep 0.02
    done
    echo "Error: Timeout expired (90 seconds)" >&2
    exit 3
}

case "$*" in
"device monitor") exec tail -n +1 -f "$dir/events" ;;
"device wifi rescan") ;;
"-t -f SIGNAL,SSID,SECURITY device wifi list --rescan no") cat "$dir/networks" ;;
"-t -f ACTIVE,SSID device wifi list --rescan no") cat "$dir/active" ;;
"-t -f UUID,TYPE connection show")
    echo "0-0:802-3-ethernet"
    for file in "$dir"/profiles/*; do
        [ -e "$file" ] && echo "$(basename "$file"):802-11-wireless"
    done
    exit 0
    ;;
"-t -f "*" connection show uuid "*) cat "$dir/profiles/$7" ;;
"connection add type wifi con-name "*)
    printf '802-11-wireless.ssid:%s\n802-11-wireless-security.key-mgmt:wpa-psk\n' \
        "${10}" >"$dir/profiles/new-1"
    echo "Connection '$6' (new-1) successfully added."
    ;;
"connection up uuid "*) up "$4" "$5" "$6" ;;
"connection down uuid "*) touch "$dir/down" ;;
"connection delete uuid "*) rm "$dir/profiles/$4" ;;
*)
    echo "Error: unexpected call: $*" >&2
    exit 98
    ;;
esac
