#!/usr/bin/env bash
# Destructive lifecycle only in an explicitly disposable Arch. No uploads,
# desktop changes or sandbox workarounds; the source checkout is only read.
set -euo pipefail
mode=${1:-package}
[[ $# -le 1 && ( $mode == package || $mode == gui ) ]] || { echo 'Usage: arch-ci.sh [package|gui]' >&2; exit 2; }
[[ $EUID == 0 && $(uname -m) == x86_64 && -f /etc/arch-release ]]
case ${RUSTLE_DISPOSABLE_ARCH:-} in
  yes) [[ -e /.dockerenv || -e /run/.containerenv ]] || { echo 'Requires a disposable OCI image' >&2; exit 1; };;
  vm) systemd-detect-virt --vm --quiet || { echo 'Requires a disposable Arch VM' >&2; exit 1; };;
  *) echo 'Requires explicit disposal opt-in: RUSTLE_DISPOSABLE_ARCH=yes (OCI) or vm (VM)' >&2; exit 1;;
esac
[[ -f /source/Cargo.lock && ! -e /tmp/rustle-ci && ! -e /home/rustlebuild ]]
if pacman -Q rustle >/dev/null 2>&1 || [[ -e /usr/bin/rustle || -L /usr/bin/rustle ]]; then
  echo 'Refusing to replace a pre-existing Rustle installation' >&2; exit 1
fi
pacman -Syu --noconfirm --needed base-devel git rustup gtk3 webkit2gtk-4.1 gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav \
  dbus polkit jq curl openssl desktop-file-utils nodejs python
pacman -Q gtk3 webkit2gtk-4.1 gstreamer
pkg-config --modversion gtk+-3.0 webkit2gtk-4.1 gstreamer-1.0
useradd -m rustlebuild
builder=(runuser -u rustlebuild -- env HOME=/home/rustlebuild RUSTUP_TOOLCHAIN=1.100.1 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0)
"${builder[@]}" bash -euo pipefail -s -- "$mode" <<'BUILD'
git -c safe.directory=/source clone --quiet --no-local /source /tmp/rustle-ci
cd /tmp/rustle-ci
# Use the local Git transport across UIDs, without accessing shared object files directly.
test "$(git rev-parse HEAD)" = "$(git -c safe.directory=/source -C /source rev-parse HEAD)"
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --component rustfmt --component clippy --no-self-update
rustc -V; cargo -V
cargo fetch --locked --target x86_64-unknown-linux-gnu
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
node --test tests/*.cjs
if [[ $1 == gui ]]; then
  cargo build --locked --offline -p rustle
  cargo test -p rustle --locked --offline --no-run --message-format=json | python3 -c '
import sys,json
paths = [m["executable"] for m in map(json.loads,sys.stdin) if m.get("reason")=="compiler-artifact" and m.get("executable") and m["profile"]["test"] and m["target"]["name"]=="rustle"]
if len(paths) != 1: sys.exit("expected one Rustle test executable")
print(paths[0])' > "$HOME/gtk-test-exe"
fi
packaging/linux/prepare.sh "$HOME/arch-package"
cd "$HOME/arch-package"
SOURCE_DATE_EPOCH=$(cat SOURCE_DATE_EPOCH); export SOURCE_DATE_EPOCH
makepkg --verifysource
makepkg --cleanbuild --check --noconfirm
BUILD
packages=(/home/rustlebuild/arch-package/rustle-*.pkg.tar.zst)
[[ ${#packages[@]} -eq 1 && -f ${packages[0]} ]]
"${builder[@]}" /tmp/rustle-ci/packaging/linux/verify-package.sh "${packages[0]}"
qa=$("${builder[@]}" mktemp -d /home/rustlebuild/qa-arch-install-XXXXXXXX)
qa_builder=("${builder[@]}" env "RUSTLE_QA_PACKAGE_PARENT=$qa")
"${qa_builder[@]}" bash -euo pipefail <<'SEED'
cd "$RUSTLE_QA_PACKAGE_PARENT"
mkdir -m 700 home config data state cache empty
mkdir -m 700 data/Rustle
printf '%s\n' 'Rustle synthetic uninstall profile sentinel' > data/Rustle/uninstall-canary.txt
sha256sum data/Rustle/uninstall-canary.txt > profile.sha256
SEED
installed=0
uninstall_on_exit() {
  local status=$?
  if (( installed )) && ! pacman -R --noconfirm rustle; then
    echo 'FAIL fallback uninstall inside disposable Arch' >&2
    status=1
  fi
  return "$status"
}
trap uninstall_on_exit EXIT
pacman -U --noconfirm "${packages[0]}"
installed=1
cli_rc=0
"${qa_builder[@]}" bash -euo pipefail <<'CLI' || cli_rc=$?
cd "$RUSTLE_QA_PACKAGE_PARENT/empty" || exit 1
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
export HOME="$RUSTLE_QA_PACKAGE_PARENT/home" XDG_DATA_HOME="$RUSTLE_QA_PACKAGE_PARENT/data"
export XDG_CONFIG_HOME="$RUSTLE_QA_PACKAGE_PARENT/config" XDG_STATE_HOME="$RUSTLE_QA_PACKAGE_PARENT/state"
export XDG_CACHE_HOME="$RUSTLE_QA_PACKAGE_PARENT/cache"
owner=$(pacman -Qoq /usr/bin/rustle) || exit 1
version=$(/usr/bin/rustle --version) || exit 1
[[ $owner == rustle && $version == 'Rustle 0.1.0' ]] || exit 1
echo 'PASS installed CLI: exact pacman owner and version from empty cwd without a display'
CLI
gui_rc=0
if [[ $mode == package ]]; then
  echo 'NOT TESTED native GUI: package-only mode requested'
elif (( cli_rc )); then
  echo 'BLOCKED native GUI: installed CLI check failed' >&2
  gui_rc=1
elif ! pacman -S --noconfirm --needed weston ttf-dejavu sway wayland libxkbcommon grim pulseaudio ffmpeg; then
  echo 'BLOCKED native GUI: could not install disposable compositor test dependencies' >&2
  gui_rc=1
elif ! "${builder[@]}" bwrap --unshare-user --unshare-pid --ro-bind / / -- /usr/bin/true >/dev/null 2>&1; then
  echo 'BLOCKED native GUI: bwrap cannot open a sandbox with user/PID namespaces here; retry in a disposable Arch VM without weakening policy' >&2
  gui_rc=1
else
  weston_rc=0 daily_rc=0
  "${qa_builder[@]}" bash -euo pipefail <<'WESTON' || weston_rc=$?
cd /tmp/rustle-ci || exit 1
gtk_test=$(cat "$HOME/gtk-test-exe") || exit 1
RUSTLE_QA_PUBLIC_LISTS=1 tests/linux/weston-smoke.sh /usr/bin/rustle target/debug/rustle "$gtk_test" || exit $?
cd "$RUSTLE_QA_PACKAGE_PARENT" || exit 1
# Do not leave a hash file that purports to have checked an absent database.
profile=$(sha256sum qa-release-installed/browser.sqlite3) || exit 1
printf '%s\n' "$profile" > browser.sha256
WESTON
  "${qa_builder[@]}" bash -euo pipefail <<'SWAY' || daily_rc=$?
cd /tmp/rustle-ci || exit 1
RUSTLE_QA_AV=1 RUSTLE_QA_SCREENSHOT="$RUSTLE_QA_PACKAGE_PARENT/fixture.png" python3 tests/linux/wayland-daily.py /usr/bin/rustle
SWAY
  if (( weston_rc )); then echo "FAIL Weston native GUI (exit $weston_rc)" >&2; gui_rc=1; fi
  if (( daily_rc )); then echo "FAIL Sway native GUI (exit $daily_rc)" >&2; gui_rc=1; fi
fi
pacman -R --noconfirm rustle
installed=0
if pacman -Q rustle >/dev/null 2>&1; then echo 'FAIL package remains installed' >&2; exit 1; fi
[[ ! -e /usr/bin/rustle && ! -e /usr/share/applications/io.github.bigmac0056.Rustle.desktop ]]
"${qa_builder[@]}" bash -euo pipefail <<'VERIFY'
cd "$RUSTLE_QA_PACKAGE_PARENT"
sha256sum -c profile.sha256
if [[ -f browser.sha256 ]]; then
  sha256sum -c browser.sha256
else
  echo 'NOT TESTED GUI database surviving uninstall; only the pre-existing synthetic profile canary was checked'
fi
VERIFY
echo 'PASS Arch install/uninstall and unchanged isolated pre-existing profile canary'
if (( cli_rc )); then echo 'FAIL installed CLI owner/version or execution' >&2; fi
if (( cli_rc == 0 )) && [[ -d /verified ]]; then
  sha256sum "${packages[0]}"
  install -m644 "${packages[0]}" /verified/
fi
(( cli_rc == 0 && gui_rc == 0 ))
