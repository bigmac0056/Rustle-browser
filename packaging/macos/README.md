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
