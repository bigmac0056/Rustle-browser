#!/usr/bin/env bash
# Create an individually checksummed, local makepkg input for one Git commit.
set -euo pipefail
[[ $# == 1 && ! -e "$1" && ! -L "$1" ]] || { echo 'Usage: prepare.sh NEW-OUTPUT-DIRECTORY' >&2; exit 2; }
root=$(cd -- "$(dirname -- "$0")/../.." && pwd -P)
head=$(git -C "$root" rev-parse --verify 'HEAD^{commit}')
# Do not imply that local edits are in a package built from HEAD.
[[ -z "$(git -C "$root" status --porcelain --untracked-files=all)" ]] || { echo 'Commit or isolate local changes before packaging.' >&2; exit 1; }
mkdir -m 700 -- "$1"
out=$(cd -- "$1" && pwd -P)
git -C "$root" archive --format=tar --prefix=rustle-source/ --output="$out/rustle-source.tar" "$head"
if command -v sha256sum >/dev/null; then digest=$(sha256sum "$out/rustle-source.tar"); else digest=$(shasum -a 256 "$out/rustle-source.tar"); fi
digest=${digest%% *}
[[ $digest =~ ^[0-9a-f]{64}$ ]]
git -C "$root" show "$head:packaging/linux/PKGBUILD" | sed "s/@SOURCE_SHA256@/$digest/g" > "$out/PKGBUILD"
grep -Fqx "sha256sums=('$digest')" "$out/PKGBUILD"
printf '%s\n' "$head" > "$out/SOURCE_COMMIT"
git -C "$root" show -s --format=%ct "$head" > "$out/SOURCE_DATE_EPOCH"
printf 'Prepared source %s; archive SHA-256 %s\n' "$head" "$digest"
