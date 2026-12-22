"""Stage only the pinned WebKit-compatible Bitwarden tree before signing."""
import hashlib
from pathlib import Path
import sys

EXPECTED = 'a5a05abb27dc201cbcf97c1762b09304dda42ccf5a4401a9365fb639aa170a66'


OSS_EXPECTED = '48708627f1657fee9f70257acba114fcb02965a8130cc763c680d6d63651d82c'


def bundle(root, destination, expected=EXPECTED):
    if root.is_symlink() or not root.is_dir():
        raise SystemExit('Missing Bitwarden directory. Run tests/macos-webkit/prepare.py --manager')
    destination.mkdir()
    digest = hashlib.sha256()
    for source in sorted(root.rglob('*'), key=bytes):
        if source.is_symlink():
            raise SystemExit('Unexpected link in Bitwarden resources')
        if source.is_dir():
            continue
        if not source.is_file():
            raise SystemExit('Unexpected entry in Bitwarden resources')
        relative = source.relative_to(root)
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        data = source.read_bytes()
        digest.update(bytes(relative) + b'\0' + hashlib.sha256(data).digest())
        # Verify every upstream byte, including maps, before signing.
        # Only the OSS build has an independently pinned slim tree.
        if expected == OSS_EXPECTED and relative.suffix == '.map':
            continue
        with target.open('xb') as output:
            output.write(data)
    if digest.hexdigest() != expected:
        raise SystemExit('Unexpected Bitwarden resources. Refusing to sign.')


if __name__ == '__main__':
    expected = OSS_EXPECTED if sys.argv[3:] == ['--oss'] else EXPECTED
    bundle(Path(sys.argv[1]), Path(sys.argv[2]), expected)
