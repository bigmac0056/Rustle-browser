#!/usr/bin/env bash
# A separate, synthetic headless Weston, never the operator's desktop.
# Release uses --release-smoke. Optional debug extends coverage through existing
# native Rustle drivers; it is not substituted for the release evidence.
set -euo pipefail
[[ $# -ge 1 && $# -le 3 ]] || { echo 'Usage: weston-smoke.sh RELEASE-BINARY [DEBUG-BINARY [GTK-TEST-BINARY]]' >&2; exit 2; }
[[ $(uname -s) == Linux && $EUID != 0 ]] || { echo 'Use unprivileged Linux' >&2; exit 1; }
case ${WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS-} in ''|0) ;; *) echo 'Refusing a disabled sandbox' >&2; exit 1;; esac
root=$(cd -- "$(dirname -- "$0")/../.." && pwd -P)
release=$(realpath -e -- "$1")
debug=''
if [[ $# -ge 2 ]]; then debug=$(realpath -e -- "$2"); fi
gtk_test=''
if [[ $# -ge 3 ]]; then gtk_test=$(realpath -e -- "$3"); fi
[[ -x $release ]]
t=$(mktemp -d)
cleanup() {
  if [[ -n ${fixture_pid:-} ]]; then kill "$fixture_pid" 2>/dev/null || :; wait "$fixture_pid" 2>/dev/null || :; fi
  if [[ -n ${weston_pid:-} ]]; then kill "$weston_pid" 2>/dev/null || :; wait "$weston_pid" 2>/dev/null || :; fi
  rm -rf -- "$t"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
umask 077
export HOME="$t/home" XDG_RUNTIME_DIR="$t/runtime" XDG_CONFIG_HOME="$t/config" XDG_DATA_HOME="$t/data" XDG_STATE_HOME="$t/state" XDG_CACHE_HOME="$t/cache"
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME" "$t/empty"
unset DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
export WAYLAND_DISPLAY=rustle-qa GDK_BACKEND=wayland XDG_SESSION_TYPE=wayland NO_AT_BRIDGE=1
# Private session bus; do not talk to the user's desktop portal or other apps.
export XDG_CURRENT_DESKTOP=weston
cd "$t/empty"
weston --backend=headless-backend.so --socket="$WAYLAND_DISPLAY" --idle-time=0 --width=1280 --height=800 --no-config --log="$t/weston.log" >/dev/null 2>&1 &
weston_pid=$!
for _ in {1..150}; do [[ -S $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY ]] && break; kill -0 "$weston_pid" || break; sleep .1; done
[[ -S $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY ]] || { echo 'Weston failed to create its dedicated socket' >&2; exit 1; }
run_gui() {
  local label=$1 limit=$2 required=$3; shift 3
  local rc=0
  timeout -k 5 "$limit" dbus-run-session -- "$@" >"$t/result" 2>&1 || rc=$?
  grep '^PASS ' "$t/result" || :
  if (( rc )) || ! grep -Fq "$required" "$t/result"; then
    # The fixture has no real users, but raw GTK/DBus logs can still include paths.
    grep -Ei 'smoke timeout|smoke timed out|sandbox|bwrap|unknown option|error.*display|timed out:|fixture assertion:|panicked at|GTK fixture child failed|public lists:|GTK pristine start|missing GTK debug binary|build the debug rustle|adblock fixture timeout' "$t/result" | sed -E 's#/[^ ]{2,}#<path>#g' | head -12 >&2 || :
    echo "FAIL $label (exit $rc, required marker: $required)" >&2; return 1
  fi
}
qa="$t/qa-release-packaged"
if [[ -n ${RUSTLE_QA_PACKAGE_PARENT:-} ]]; then
  parent=$RUSTLE_QA_PACKAGE_PARENT
  [[ $parent == /*/qa-arch-install-* && $(realpath -e -- "$parent") == "$parent" && -O $parent && -d $parent ]]
  qa="$parent/qa-release-installed"
  [[ ! -e $qa && ! -L $qa ]]
fi
run_gui 'packaged GUI' 90 'PASS native smoke; closing' "$release" --release-smoke "$qa"
for marker in 'PASS release state:' 'PASS round=0 ' 'PASS round=1 '; do grep -Fq "$marker" "$t/result"; done
[[ -f "$qa/browser.sqlite3" ]]
echo 'PASS release outside checkout on a dedicated Wayland socket, no X11 display'
[[ -n $debug ]] || exit 0
failed=0
if [[ -n $gtk_test ]]; then
  export RUSTLE_GTK_TEST_BINARY="$debug"
  run_gui 'GTK Split native' 300 '1 passed;' "$gtk_test" gtk_split_children_stay_live --ignored --test-threads=1 --nocapture || failed=1
  grep -Fq 'PASS GTK actual allocations:' "$t/result" || failed=1
  grep -Fq 'PASS GTK private native ephemeral readback' "$t/result" || failed=1
fi
export RUSTLE_STATE_KEY="qa-wayland-$$-$RANDOM"
for place in top bottom left right; do
  run_gui "debug $place" 100 'PASS reload restores the start page' "$debug" --smoke "$place" || failed=1
done
fixture() {
  # A previous stage's port can survive until the background shell opens
  # its redirection. Require this child's own readiness record.
  local log="$t/fixture-$1" prefix="RUSTLE_STAGE${1}_FIXTURE=" line
  : > "$log"
  python3 -u "$root/tests/stage${1}_fixture.py" --port 0 > "$log" 2>&1 &
  fixture_pid=$!
  for _ in {1..100}; do
    if line=$(grep -m1 "^$prefix" "$log"); then
      origin=${line#"$prefix"}
      if [[ $origin =~ ^http://127\.0\.0\.1:[0-9]+$ ]]; then
        echo "PASS local fixture $1 ready"
        return 0
      fi
    fi
    kill -0 "$fixture_pid" 2>/dev/null || break
    sleep .05
  done
  echo "FAIL local fixture $1 did not report a loopback origin" >&2
  return 1
}
fixture 2
run_gui 'debug navigation' 150 'PASS navigation smoke:' "$debug" --navigation-smoke "$origin" || failed=1
kill "$fixture_pid"; wait "$fixture_pid" || :; unset fixture_pid
fixture 3
# Replay validates its own QA prefix and an unused, short-timeout state.
export RUSTLE_STATE_KEY="qa-tabs-$$-$RANDOM"
state="$root/.stage3-local/state/$RUSTLE_STATE_KEY"
mkdir -p -- "$root/.stage3-local/state"
mkdir -m 700 -- "$state"
printf '%s\n' '{"inactivity_seconds":2,"placement":"top"}' > "$state/config.json"
for phase in write restore; do
  case $phase in write) marker='persisted the normal-tab reorder and active choice';; restore) marker='reordered page loads when selected after restart';; esac
  run_gui "debug session $phase" 180 "$marker" "$debug" --tabs-smoke "$origin" "$phase" || failed=1
done
kill "$fixture_pid"; wait "$fixture_pid" || :; unset fixture_pid
fixture 35
export RUSTLE_STATE_KEY="qa-adblock-$$-$RANDOM"
for phase in write restore; do
  case $phase in
    write) marker='GTK: redirect back to allowed host bypasses filtering';;
    restore) marker='GTK relaunch: localhost filters both resources and selector';;
  esac
  run_gui "debug Shield $phase" 210 "$marker" "$debug" --adblock-smoke "$origin" "$phase" || failed=1
done
exit "$failed"
