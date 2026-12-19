#!/bin/bash
# Offline package rehearsal. Uses only a newly-created product worktree QA directory.
set -euo pipefail
export LC_ALL=C
umask 077

fail() { printf 'Rustle update rehearsal: %s\n' "$*" >&2; exit 1; }
pass() { printf 'PASS %s\n' "$*"; }
[[ $(/usr/bin/uname -s) == Darwin ]] || fail 'macOS only'
[[ $# == 4 ]] || fail 'usage: rehearse-update.sh BASE_DMG BASE_SHA256 NEXT_DMG NEXT_SHA256'
base_input=$1
base_sum=$2
next_input=$3
next_sum=$4
for sum in "$base_sum" "$next_sum"; do
  [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || fail 'expected an independently recorded lowercase SHA-256'
done
[[ "$base_sum" != "$next_sum" ]] || fail 'baseline and candidate must be distinct packages'
for input in "$base_input" "$next_input"; do
  [[ -f "$input" && ! -L "$input" && -r "$input" ]] || fail 'input must be a readable regular image'
done
here=$(cd -- "$(/usr/bin/dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(cd -- "$here/../.." && pwd -P)
parent="$repo/.stage1-local/stage-16"
[[ -d "$parent" && ! -L "$parent" && ! -L "$repo/.stage1-local" ]] || fail 'missing plain stage-16 QA directory'
qa=$(/usr/bin/mktemp -d "$parent/qa-update-rehearsal.XXXXXXXX")
profile="$qa/qa-release-upgrade-profile"
installed="$qa/Installed-Rustle.app"
backup="$qa/Previous-Rustle.app"
prepared="$qa/prepared"
mount="$qa/mount"
attached=0
cleanup() {
  if [[ "$attached" == 1 ]]; then /usr/bin/hdiutil detach "$mount" >/dev/null || return 1; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -m 700 -- "$mount" "$prepared"
printf 'REHEARSAL_ROOT %s\n' "$qa"

hash_file() { /usr/bin/shasum -a 256 -- "$1" | /usr/bin/awk '{print $1}'; }
check_hash() { [[ $(hash_file "$1") == "$2" ]]; }
verify_bundle() {
  bundle=$1
  [[ -d "$bundle" && ! -L "$bundle" ]] || fail 'not a regular app bundle'
  [[ -x "$bundle/Contents/MacOS/Rustle" && ! -L "$bundle/Contents/MacOS/Rustle" ]] || fail 'missing native binary'
  [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$bundle/Contents/Info.plist") == com.github.bigmac0056.rustle-browser ]] || fail 'unexpected bundle id'
  /usr/bin/codesign --verify --strict "$bundle"
}
extract() {
  image=$1
  target=$2
  /usr/bin/hdiutil verify "$image" </dev/null >/dev/null
  /usr/bin/hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mount" "$image" </dev/null >/dev/null
  attached=1
  verify_bundle "$mount/Rustle.app"
  /usr/bin/ditto "$mount/Rustle.app" "$target"
  verify_bundle "$target"
  /usr/bin/hdiutil detach "$mount" >/dev/null
  attached=0
}
run_state() {
  "$1/Contents/MacOS/Rustle" --release-state-smoke "$profile" "$2"
}
state_snapshot() {
  [[ -f "$profile/browser.sqlite3" && ! -L "$profile/browser.sqlite3" ]] || fail 'isolated database is missing'
  [[ -f "$profile/config.json" && ! -L "$profile/config.json" ]] || fail 'isolated settings are missing'
  {
    /usr/bin/sqlite3 -readonly "$profile/browser.sqlite3" '.dump'
    /usr/bin/cat -- "$profile/config.json"
  } | /usr/bin/shasum -a 256 | /usr/bin/awk '{print $1}'
}
check_state() { [[ $(state_snapshot) == "$initial_state" ]] || fail 'isolated database or settings changed'; }

cp -p -- "$base_input" "$qa/base.dmg"
cp -p -- "$next_input" "$qa/candidate.dmg"
check_hash "$qa/base.dmg" "$base_sum" || fail 'baseline digest mismatch'
check_hash "$qa/candidate.dmg" "$next_sum" || fail 'candidate digest mismatch'
extract "$qa/base.dmg" "$installed"
extract "$qa/candidate.dmg" "$prepared/Rustle.app"
base_exe=$(hash_file "$installed/Contents/MacOS/Rustle")
next_exe=$(hash_file "$prepared/Rustle.app/Contents/MacOS/Rustle")
[[ "$base_exe" != "$next_exe" ]] || fail 'expected two distinct binaries'
pass 'both expected digests, read-only disk image verification and strict ad-hoc app seals'

run_state "$installed" seed
run_state "$installed" verify
initial_state=$(state_snapshot)
/usr/bin/ditto "$profile" "$qa/profile-backup"
pass 'baseline seeded and verified disposable SQLite/settings'

cp -p -- "$qa/candidate.dmg" "$qa/damaged.dmg"
# Mutate one byte only in the deliberately unauthentic candidate copy.
printf 'RUSTLE-QA-BAD' | /bin/dd of="$qa/damaged.dmg" bs=1 seek=0 conv=notrunc 2>/dev/null
if check_hash "$qa/damaged.dmg" "$next_sum"; then fail 'damaged image unexpectedly matched its expected digest'; fi
/usr/bin/ditto "$prepared/Rustle.app" "$qa/damaged.app"
printf '\nDisposable QA corruption marker.\n' >> "$qa/damaged.app/Contents/Resources/LICENSE"
if /usr/bin/codesign --verify --strict "$qa/damaged.app" >"$qa/damaged-seal.log" 2>&1; then
  fail 'damaged app unexpectedly passed the strict seal'
fi
[[ $(hash_file "$installed/Contents/MacOS/Rustle") == "$base_exe" ]] || fail 'baseline changed after rejecting damaged copy'
check_state
pass 'damaged image rejected before activation; damaged app seal rejected; installed QA bundle and state unchanged'

mv -- "$installed" "$backup"
if ! mv -- "$prepared/Rustle.app" "$installed"; then
  mv -- "$backup" "$installed"
  fail 'candidate activation failed; put baseline back'
fi
if ! (
  verify_bundle "$installed" &&
  [[ $(hash_file "$installed/Contents/MacOS/Rustle") == "$next_exe" ]] &&
  run_state "$installed" verify &&
  [[ $(state_snapshot) == "$initial_state" ]]
); then
  mv -- "$installed" "$qa/rejected-candidate.app"
  mv -- "$backup" "$installed"
  mv -- "$profile" "$qa/rejected-profile"
  /usr/bin/ditto "$qa/profile-backup" "$profile"
  check_state
  fail 'post-activation verification failed; restored isolated baseline bundle and profile'
fi
pass 'candidate preserved baseline history/bookmarks/session/settings'

mv -- "$installed" "$qa/verified-candidate.app"
mv -- "$backup" "$installed"
verify_bundle "$installed"
[[ $(hash_file "$installed/Contents/MacOS/Rustle") == "$base_exe" ]] || fail 'backup binary not restored'
run_state "$installed" verify
check_state
pass 'rollback restored exact baseline binary and preserved the same synthetic profile'
printf 'BASE_BINARY_SHA256 %s\nNEXT_BINARY_SHA256 %s\nPROFILE_SQL_CONFIG_SHA256 %s\n' "$base_exe" "$next_exe" "$initial_state"
printf 'Local only: applications folder, real profiles, default browser, and publishing untouched.\n'
