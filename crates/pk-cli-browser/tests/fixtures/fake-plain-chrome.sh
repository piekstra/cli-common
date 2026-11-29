#!/bin/sh
# Stands in for the plain sign-in Chrome in pk-cli-browser's tests
# (src/handoff/tests.rs): no debug port, run until SIGINT. Records its
# arguments in `plain-args` in the profile. What it does is chosen by words
# in its start page:
#   `sign-in` adds a newer `sid` cookie row to the profile's cookie
#     database (with sqlite3), like a sign-in Chrome has written to disk;
#   `quit-at-once` exits by itself, like an owner quitting with Cmd+Q;
#   `crash-on-quit` records `Crashed` as its exit type when it quits;
#   `leave-browser` starts a `sleep` and names it in SingletonLock, like a
#     wrapper whose browser outlives it.
# Otherwise it waits. On SIGINT it records its exit type (`Normal`) and
# exits 0, as Chrome does.
# Launched with --remote-debugging-port (the settings launch), it exits 3
# at once when `exit-at-once` is in the profile, like a Chrome that fails to
# start, and with `dead-port` there it advertises a port nothing listens on.
dir=
port=
leave=
sign=
quit_now=
exit_type=Normal
for arg in "$@"; do
  case "$arg" in
    --user-data-dir=*) dir="${arg#--user-data-dir=}" ;;
    --remote-debugging-port=*) port=1 ;;
    *) case "$arg" in *leave-browser*) leave=1 ;; esac
       case "$arg" in *sign-in*) sign=1 ;; esac
       case "$arg" in *quit-at-once*) quit_now=1 ;; esac
       case "$arg" in *crash-on-quit*) exit_type=Crashed ;; esac ;;
  esac
done
[ -n "$dir" ] || exit 2
for arg in "$@"; do
  printf '%s\n' "$arg"
done > "$dir/plain-args"
mkdir -p "$dir/Default"
# Before anything a test waits on, so the first SIGINT finds the trap.
quit() {
  printf '{"profile":{"exit_type":"%s"}}\n' "$exit_type" > "$dir/Default/Preferences"
  exit 0
}
trap quit INT
if [ -n "$port" ]; then
  [ ! -e "$dir/exit-at-once" ] || exit 3
  # Port 1 is never a debug server here.
  [ -e "$dir/dead-port" ] && printf '1\n/devtools/browser/fake-browser-id\n' > "$dir/DevToolsActivePort"
fi
if [ -n "$leave" ]; then
  sleep 30 &
  ln -s "fake-host-$!" "$dir/SingletonLock"
fi
sleep 0.3
[ -z "$sign" ] || sqlite3 "$dir/Default/Cookies" \
  "insert into cookies (host_key, name, creation_utc) values ('.example.com', 'sid', 200)"
[ -z "$quit_now" ] || quit
while :; do
  sleep 0.05
done
