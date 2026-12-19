set -eu
umask 077
PATH=/usr/bin:/bin:/usr/sbin:/sbin
export PATH
i=0
while kill -0 "$RUSTLE_PID" 2>/dev/null; do
  i=$((i+1))
  [ "$i" -lt 60 ] || exit 1
  sleep 1
done
exe=$RUSTLE_EXE
asset=$RUSTLE_ASSET
case $(uname -s) in
Darwin)
  app=${exe%/Contents/MacOS/Rustle}
  [ "$app/Contents/MacOS/Rustle" = "$exe" ] && [ ! -L "$app" ] || exit 1
  tmp=$(mktemp -d "$(dirname "$app")/.rustle.XXXXXXXX")
  trap 'if [ ! -d "$tmp/previous.app" ]; then rm -rf "$tmp"; fi' EXIT
  cp "$asset" "$tmp/package.zip"
  [ "$(shasum -a 256 "$tmp/package.zip" | cut -d' ' -f1)" = "$RUSTLE_EXPECTED" ] || exit 1
  ditto -x -k "$tmp/package.zip" "$tmp"
  codesign --verify --strict --deep "$tmp/Rustle.app"
  "$tmp/Rustle.app/Contents/MacOS/Rustle" --release-smoke "$tmp/qa-release-before"
  mv "$app" "$tmp/previous.app"
  if ! mv "$tmp/Rustle.app" "$app"; then mv "$tmp/previous.app" "$app"; exit 1; fi
  if ! "$exe" --release-smoke "$tmp/qa-release-after" || ! open "$app"; then
    mv "$app" "$tmp/rejected.app"
    mv "$tmp/previous.app" "$app"
    open "$app"
    exit 1
  fi
  rm -rf "$tmp/previous.app"
  rm -f "$asset"
  ;;
Linux)
  [ "$exe" = /usr/bin/rustle ] || exit 1
  [ "$(sha256sum "$asset" | cut -d' ' -f1)" = "$RUSTLE_EXPECTED" ] || exit 1
  # System packages remain under pacman's control. Do not escalate privileges
  # or pass a mutable user-owned package to an unattended privileged helper.
  xdg-open "$(dirname "$asset")"
  ;;
esac
