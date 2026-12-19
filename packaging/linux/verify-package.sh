#!/usr/bin/env bash
# Run on x86_64 Arch, before installing, and only on our locally built package.
set -euo pipefail
export LC_ALL=C
[[ $# == 1 && -f $1 && $(uname -s)/$(uname -m) == Linux/x86_64 && -f /etc/arch-release ]]
pkg=$(realpath -- "$1")
[[ $pkg == *.pkg.tar.zst ]]
t=$(mktemp -d)
trap 'rm -rf -- "$t"' EXIT
id=io.github.bigmac0056.Rustle
files=(usr/lib/rustle/{update,build,public.der} usr/bin/rustle "usr/share/applications/$id.desktop"
  "usr/share/icons/hicolor/32x32/apps/$id.png" "usr/share/icons/hicolor/128x128/apps/$id.png"
  usr/share/licenses/rustle/LICENSE usr/share/licenses/rustle/THIRD_PARTY_NOTICES.md)
# Allow only the nine declared files, their exact ancestors and package metadata.
# No install scripts, hooks, default changes, hardlinks, symlinks, profiles or dotfiles.
{
  printf '%s\n' .BUILDINFO .MTREE .PKGINFO
  for entry in "${files[@]}"; do
    printf '%s\n' "$entry"
    while [[ $entry == */* ]]; do entry=${entry%/*}; printf '%s/\n' "$entry"; done
  done
} | sort -u > "$t/expected"
bsdtar -tf "$pkg" | sort > "$t/actual"
diff -u "$t/expected" "$t/actual"
bsdtar -tvf "$pkg" > "$t/list"
if grep -q '^[^d-]' "$t/list"; then echo 'Unexpected archive object type' >&2; exit 1; fi
bsdtar -xOf "$pkg" .PKGINFO > "$t/info"
grep -qxF 'pkgname = rustle' "$t/info"
grep -qxF 'arch = x86_64' "$t/info"
grep -qxF 'depend = webkit2gtk-4.1' "$t/info"
grep -qxF 'depend = gtk3' "$t/info"
pacman -Qip "$pkg" >/dev/null
# Only extract the allowlisted payload.
bsdtar -xf "$pkg" -C "$t" "${files[@]}"
bash -n "$t/usr/lib/rustle/update"
desktop-file-validate "$t/usr/share/applications/$id.desktop"
exe="$t/usr/bin/rustle"
readelf -h "$exe" | grep 'Advanced Micro Devices X86-64'
readelf -d "$exe" > "$t/elf"
grep -E '\(NEEDED\).*libwebkit2gtk-4\.1\.so' "$t/elf"
grep -E '\(NEEDED\).*libgtk-3\.so' "$t/elf"
if grep -Eq '\((RPATH|RUNPATH)\)' "$t/elf"; then echo 'Unexpected dynamic search path' >&2; exit 1; fi
ldd "$exe" > "$t/libs"
if grep -q 'not found' "$t/libs"; then echo 'Unresolved shared library' >&2; exit 1; fi
if LC_ALL=C grep -aEq '/Users/[^/]+/|/home/[^/]+/(Desktop/|\.cargo/|.*rustle-source/)' "$exe"; then
  echo 'Unexpected developer path in executable' >&2; exit 1
fi
echo 'PASS Arch package metadata, exact contents, ELF x86_64, GTK3/WebKitGTK 4.1 and link closure'
