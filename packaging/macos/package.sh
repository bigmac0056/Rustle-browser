#!/bin/bash
# Bundle an existing Apple Silicon release executable; never run it during packaging.
set -euo pipefail
export LC_ALL=C
umask 077

fail() { printf 'macOS package: %s\n' "$*" >&2; exit 1; }
[[ $# -eq 3 || ( $# -eq 4 && ( ${4:-} == --bitwarden || ${4:-} == --bitwarden-oss ) ) ]] || fail 'usage: package.sh <version> <release-binary> <output-dir> [--bitwarden|--bitwarden-oss]'
version=$1
[[ ${#version} -le 64 && "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
  fail 'version must be bare MAJOR.MINOR.PATCH with no leading zeroes'
[[ "$(/usr/bin/uname -s)" == Darwin ]] || fail 'requires macOS'
binary=$2
[[ -f "$binary" && -r "$binary" && -x "$binary" ]] || fail 'release binary must be an executable regular file'
[[ "$binary" = /* ]] || binary="$PWD/$binary"

arch=$(/usr/bin/lipo -archs "$binary") || fail 'cannot read executable architecture'
[[ "$arch" == arm64 ]] || fail "expected a single arm64 slice, found: $arch"
header=$(/usr/bin/otool -hv "$binary") || fail 'cannot read Mach-O header'
printf '%s\n' "$header" | /usr/bin/awk '$1=="MH_MAGIC_64" && $2=="ARM64" && $5=="EXECUTE" {ok=1} END {exit !ok}' ||
  fail 'input is not an arm64 Mach-O executable'
build=$(/usr/bin/xcrun vtool -show-build "$binary") || fail 'cannot read Mach-O platform and deployment target'
min_os=$(printf '%s\n' "$build" | /usr/bin/awk '
  $1=="platform" {mac = ($2=="MACOS" || $2=="1")}
  mac && $1=="minos" {print $2; exit}
')
[[ "$min_os" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]] || fail 'missing macOS LC_BUILD_VERSION deployment target'
here=$(cd -- "$(/usr/bin/dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(cd -- "$here/../.." && pwd -P)
[[ -s "$repo/LICENSE" && -f "$repo/LICENSE" ]] || fail 'checkout must contain LICENSE'
notices="$repo/THIRD_PARTY_NOTICES.md"

/bin/mkdir -p -- "$3"
out=$(cd -- "$3" && pwd -P)
name="Rustle-${version}-macos-arm64.dmg"
if [[ ${4:-} == --bitwarden ]]; then
  name="Rustle-${version}-Bitwarden-macos-arm64.dmg"
fi
[[ ! -e "$out/$name" && ! -L "$out/$name" ]] || fail "refusing to replace $out/$name"
work=$(/usr/bin/mktemp -d "$out/.rustle-macos.XXXXXXXX")
volume="$work/stage"
mount="$work/mounted"
scratch="$work/tmp"
app="$volume/Rustle.app"
plist="$app/Contents/Info.plist"
exe="$app/Contents/MacOS/Rustle"
attached=0
cleanup() {
  local status=$?
  trap - EXIT
  if [[ $attached -eq 1 ]]; then
    if ! /usr/bin/hdiutil detach "$mount" >/dev/null; then
      printf 'macOS package: could not detach our image at %s\n' "$mount" >&2
      exit 1
    fi
  fi
  /bin/rm -rf -- "$work"
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
/bin/mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$mount" "$scratch"
export TMPDIR="$scratch"
/usr/bin/install -m 0755 "$binary" "$exe"
/usr/bin/install -m 0644 "$here/Rustle.icns" "$app/Contents/Resources/Rustle.icns"
/usr/bin/install -m 0644 "$here/Info.plist" "$plist"
/usr/bin/plutil -replace CFBundleShortVersionString -string "$version" "$plist"
/usr/bin/plutil -replace CFBundleVersion -string "$version" "$plist"
/usr/bin/plutil -replace LSMinimumSystemVersion -string "$min_os" "$plist"
/usr/bin/plutil -lint "$plist"
/usr/bin/install -m 0644 "$repo/LICENSE" "$volume/LICENSE"
/usr/bin/install -m 0644 "$repo/LICENSE" "$app/Contents/Resources/LICENSE"
if [[ -s "$notices" && -f "$notices" ]]; then
  /usr/bin/install -m 0644 "$notices" "$volume/THIRD_PARTY_NOTICES.md"
  /usr/bin/install -m 0644 "$notices" "$app/Contents/Resources/THIRD_PARTY_NOTICES.md"
fi
if [[ ${4:-} == --bitwarden ]]; then
  python3 -I "$here/bundle_bitwarden.py" "$repo/.stage1-local/ext-qa/manager-v3" "$app/Contents/Resources/Bitwarden"
elif [[ ${4:-} == --bitwarden-oss ]]; then
  archive=oss-dist-chrome-2026.11.2.zip
  resources="$app/Contents/Resources"
  prepare="$repo/tests/macos-webkit/prepare.py"
  curl -q -fsSL --retry 3 --proto '=https' --proto-redir '=https' \
    "https://github.com/bitwarden/clients/releases/download/browser-v2026.11.2/$archive" -o "$work/$archive"
  python3 -I "$prepare" --manager --oss-dir "$work"
  python3 -I "$here/bundle_bitwarden.py" "$work/manager-v3" "$resources/Bitwarden" --oss
  /usr/bin/install -m 0644 "$here/Bitwarden.txt" "$here/Bitwarden-GPL.txt" "$resources/"
  /usr/bin/install -m 0644 "$prepare" "$resources/Bitwarden-prepare.py.txt"
fi
# Drag-and-drop destination only; no files are installed on this machine.
/bin/ln -s /Applications "$volume/Applications"

# Local ad-hoc seal only. "-" does not access a Developer ID or signing secret.
# Suppress timestamp service and intentionally do not request notarization.
/usr/bin/codesign --force --sign - --timestamp=none "$app"
/usr/bin/codesign --verify --strict --verbose=2 "$app"

image="$work/$name"
# macOS runners occasionally report a busy volume while creating a DMG.
for attempt in 1 2 3; do
  candidate="$work/attempt-$attempt.dmg"
  if /usr/bin/hdiutil create -srcfolder "$volume" -fs HFS+ -volname "Rustle $version" \
      -format UDZO -imagekey zlib-level=9 "$candidate" </dev/null 2>"$work/create.err"; then
    /bin/mv "$candidate" "$image"
    break
  fi
  cat "$work/create.err" >&2
  if [[ "$attempt" == 3 ]] || ! grep -q 'Resource busy' "$work/create.err"; then
    fail 'could not create DMG'
  fi
  sleep "$((attempt * 3))"
done
/usr/bin/hdiutil verify "$image" </dev/null
/usr/bin/hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mount" "$image" </dev/null
attached=1
mounted_app="$mount/Rustle.app"
mounted_exe="$mounted_app/Contents/MacOS/Rustle"
mounted_plist="$mounted_app/Contents/Info.plist"
[[ -f "$mounted_exe" && -x "$mounted_exe" ]] || fail 'missing executable in the image'
if [[ ${4:-} == --bitwarden-oss ]]; then
  [[ -s "$mounted_app/Contents/Resources/Bitwarden/manifest.json" ]] || fail 'missing Bitwarden manifest'
fi
/usr/bin/cmp "$exe" "$mounted_exe"
/usr/bin/cmp "$plist" "$mounted_plist"
/usr/bin/cmp "$here/Rustle.icns" "$mounted_app/Contents/Resources/Rustle.icns"
[[ "$(/usr/bin/lipo -archs "$mounted_exe")" == arm64 ]] || fail 'unexpected image architecture'
/usr/bin/plutil -lint "$mounted_plist"
/usr/bin/codesign --verify --strict --verbose=2 "$mounted_app"
[[ "$(/usr/bin/readlink "$mount/Applications")" == /Applications ]] || fail 'missing Applications link'
/usr/bin/cmp "$repo/LICENSE" "$mount/LICENSE"
if [[ -s "$notices" && -f "$notices" ]]; then
  /usr/bin/cmp "$notices" "$mount/THIRD_PARTY_NOTICES.md"
fi
/usr/bin/hdiutil detach "$mount"
attached=0

/bin/chmod 0644 "$image"
# Same-filesystem hard link publishes the complete image atomically, without
# ever overwriting an existing output. Cleanup removes only our private staging.
/bin/ln "$image" "$out/"
printf 'Created %s (arm64; ad hoc, not Developer ID-signed or notarized).\n' "$out/$name"
