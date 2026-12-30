#!/bin/sh
# Stand-in for nmcli. Tests start it through a symlink; the directory of the
# symlink holds its state:
#
#   networks       output of the SIGNAL,SSID,SECURITY list
#   active         output of the ACTIVE,SSID list
#   correct        the passwd-file line the network accepts
#   up-error       makes "connection up" fail with this text
#   up-timeout     makes "connection up" reach its time limit
#   up-hangs       makes "connection up" run until "connection down"
#   keyring        the passwd-file line in the desktop's keyring, for profiles
#                  with psk-flags 1. Empty if the keyring has no password. No
#                  file if there is no keyring at all
#   wait-at        a call, or its beginning, as in "args". It waits until this
#                  file is removed
#   add-error      makes "connection add" fail with this text
#   active-profiles  output of the UUID,TYPE list of active profiles
#   down-error     makes "connection down" fail. With the text "already ended",
#                  the profile is no longer active afterwards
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
wait_at=$(cat "$dir/wait-at" 2>/dev/null)
case "$call" in
"${wait_at:-none}"*)
    # The limit only protects the tests.
    for _ in $(seq 1000); do
        [ -e "$dir/wait-at" ] || break
        sleep 0.02
    done
    ;;
esac

need_authentication() {
    echo "wlan0: connecting (need authentication)" >>"$dir/events"
}

fail() {
    echo "Error: Connection activation failed: $1" >&2
    exit 4
}

timeout_expired() {
    echo "Error: Timeout expired (90 seconds)" >&2
    exit 3
}

# The limit only protects the tests.
wait_for_down() {
    for _ in $(seq 1000); do
        [ -e "$dir/down" ] && fail "Disconnected by user"
        sleep 0.02
    done
    timeout_expired
}

# NetworkManager asks nmcli, then the keyring.
up_with_keyring() {
    need_authentication
    echo "Warning: password for '802-11-wireless-security.psk' not given in 'passwd-file' and nmcli cannot ask without '--ask' option." >&2
    [ -e "$dir/keyring" ] || fail "Secrets were required, but not provided"
    if [ -s "$dir/keyring" ]; then
        echo "wlan0: connecting (prepare)" >>"$dir/events"
        sleep 0.1 # the handshake
        [ "$(cat "$dir/keyring")" = "$(cat "$dir/correct")" ] && exit 0
        need_authentication
    fi
    # The desktop's own password dialog is open now.
    wait_for_down
}

up() {
    [ -e "$dir/up-hangs" ] && wait_for_down
    [ -e "$dir/up-timeout" ] && timeout_expired
    [ -e "$dir/up-error" ] && fail "$(cat "$dir/up-error")"
    saved=$(cat "$dir/secrets/$1" 2>/dev/null)
    given=
    if [ "$2 $3" = "passwd-file /dev/stdin" ]; then
        given=$(cat)
        printf '%s\n' "$given" >>"$dir/stdin"
    fi
    name=$(sed -n 's/^connection.id://p' "$dir/profiles/$1")
    echo "wlan0: using connection '$name'" >>"$dir/events"
    [ -z "$given" ] && grep -q '^802-11-wireless-security.psk-flags:1' "$dir/profiles/$1" && up_with_keyring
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
        sleep 0.1 # the handshake
        [ "$given" = "$(cat "$dir/correct")" ] && exit 0
    fi
    [ -n "$given" ] && need_authentication
    # The real one would ask again and again. Asking just once more shows
    # whether that is enough.
    wait_for_down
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
"-t -f UUID,TYPE connection show --active") cat "$dir/active-profiles" ;;
"-t -f "*" connection show uuid "*) cat "$dir/profiles/$7" ;;
"connection add type wifi con-name "*)
    [ -e "$dir/add-error" ] && fail "$(cat "$dir/add-error")"
    printf 'connection.id:%s\n802-11-wireless.ssid:%s\n802-11-wireless-security.key-mgmt:wpa-psk\n' \
        "$6" "${10}" >"$dir/profiles/new-1"
    echo "Connection '$6' (new-1) successfully added."
    ;;
"connection up uuid "*) up "$4" "$5" "$6" ;;
"connection down uuid "*)
    touch "$dir/down"
    if [ -e "$dir/down-error" ]; then
        [ "$(cat "$dir/down-error")" = "already ended" ] && : >"$dir/active-profiles"
        echo "Error: '$4' is not an active connection." >&2
        exit 10
    fi
    ;;
"connection delete uuid "*) rm "$dir/profiles/$4" ;;
*)
    echo "Error: unexpected call: $*" >&2
    exit 98
    ;;
esac
