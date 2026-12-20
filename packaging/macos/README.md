# Rustle · macOS Apple Silicon package

Package an existing release executable from the repository root:

```sh
mkdir -p .stage1-local/tmp
export CARGO_HOME="$PWD/.stage1-local/cargo" TMPDIR="$PWD/.stage1-local/tmp"
cargo build --locked --release --target aarch64-apple-darwin -p rustle
bash packaging/macos/package.sh 0.1.0 target/aarch64-apple-darwin/release/rustle .stage6-local/dist
```

Use the workspace Cargo version as the bare version argument. The script requires
macOS and Xcode Command Line Tools. It emits
`Rustle-<version>-macos-arm64.dmg` and refuses to replace an existing artifact.
It accepts only an executable Mach-O with a single arm64 slice targeting macOS.
The bundle version and build version both come from the argument; the minimum
macOS version is read from the binary's deployment target (a linker floor, not a
claim of runtime testing on all supported versions). The bundle identifier is
`com.github.bigmac0056.rustle-browser`.

The image is a zlib-compressed read-only UDIF (UDZO) containing `Rustle.app`, a
drag-and-drop link to `/Applications`, the project license, and
`THIRD_PARTY_NOTICES.md` when present. License files also travel inside the app.
The script checks the image checksum, mounts read-only to its temporary directory
under the output directory, verifies the executable and app signature inside, then
detaches. It does not launch Rustle or copy anything to `/Applications`.
The procedure is repeatable in an empty output directory; Apple disk image
metadata precludes assuming byte-identical DMGs from separate runs.

**Preview distribution only:** the app has a local ad-hoc seal for Apple Silicon.
Neither the app nor the image has a Developer ID signature or a notarization
ticket; a downloaded copy can be blocked by Gatekeeper. The packaging script
does not change system security settings. Public distribution without those
warnings requires [Developer ID signing and notarization](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution).

## GitHub releases

Both macOS workflows append `--features macos-bitwarden` to the Cargo build
and `--bitwarden-oss` to the package command above. This requires network access
and Python 3. The standard DMG and update ZIP include Bitwarden OSS 2026.11.2.
Packaging checks the upstream archive before extraction and the adapted tree
before signing. The source links, adaptation script and GPL are bundled in
Contents/Resources. See [Bitwarden.txt](Bitwarden.txt).

On macOS 15.4+ enable Bitwarden from the extensions menu and grant site access
as needed. Use manual sync for changes from other devices. Updates to the
bundled extension ship with Rustle.

## Local Bitwarden build

For personal use on Apple Silicon with macOS 15.4 or newer. Use Python 3.11+
and GitHub CLI. This option uses the personal build with a separate DMG name.
Prepare the pinned archive once per checkout. If the manager directory already
exists, skip the preparation step. Packaging checks its complete file digest.

```sh
export CARGO_HOME="$PWD/.stage1-local/cargo" TMPDIR="$PWD/.stage1-local/tmp"
export CARGO_TARGET_DIR="$PWD/.stage1-local/ext-target"
mkdir -p "$TMPDIR" .stage1-local/ext-qa
gh release download browser-v2026.11.2 -R bitwarden/clients -p bit-dist-chrome-2026.11.2.zip -D .stage1-local/ext-qa --skip-existing
test -d .stage1-local/ext-qa/manager-v3 || python3 tests/macos-webkit/prepare.py --manager
cargo build --release --locked -p rustle --features macos-bitwarden
bash packaging/macos/package.sh 0.1.0 "$CARGO_TARGET_DIR/release/rustle" dist --bitwarden
```

The DMG includes the adapted Bitwarden 2026.11.2 extension in
`Rustle.app/Contents/Resources/Bitwarden`. Release builds load only the bundled
copy and verify its digest before enabling or restoring it. The WebKit adaptation
disables live SignalR updates. Use manual sync when needed. See the
[compatibility notes](../../tests/macos-webkit/README.md). The image uses a
local ad hoc signature and has no notarization or automatic extension updates.
