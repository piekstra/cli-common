#!/bin/sh
# Stands in for the plain sign-in Chrome in pk-cli-browser's tests
# (src/handoff/tests.rs): no debug port, run until SIGINT. Records its
# arguments in `plain-args` in the profile. What it does is chosen by words
# in its start page:
#   `sign-in` adds a newer `sid` cookie row to the profile's cookie
#     database (with sqlite3), like a sign-in Chrome has written to disk;
#   `quit-at-once` exits by itself, like an owner quitting with Cmd+Q;
#   `crash-on-quit` records `Crashed` as its exit type when it quits.
# Otherwise it waits. On SIGINT it records its exit type (`Normal`) and
# exits 0, as Chrome does.
dir=
sign=
quit_now=
exit_type=Normal
for arg in "$@"; do
  case "$arg" in
    --user-data-dir=*) dir="${arg#--user-data-dir=}" ;;
    *) case "$arg" in *sign-in*) sign=1 ;; esac
       case "$arg" in *quit-at-once*) quit_now=1 ;; esac
       case "$arg" in *crash-on-quit*) exit_type=Crashed ;; esac ;;
  esac
done
[ -n "$dir" ] || exit 2
for arg in "$@"; do
  printf '%s\n' "$arg"
done > "$dir/plain-args"
mkdir -p "$dir/Default"
quit() {
  printf '{"profile":{"exit_type":"%s"}}\n' "$exit_type" > "$dir/Default/Preferences"
  exit 0
}
trap quit INT
sleep 0.3
[ -z "$sign" ] || sqlite3 "$dir/Default/Cookies" \
  "insert into cookies (host_key, name, creation_utc) values ('.example.com', 'sid', 200)"
[ -z "$quit_now" ] || quit
while :; do
  sleep 0.05
done
