"""Stage only the pinned WebKit-compatible Bitwarden tree before signing."""
import hashlib
from pathlib import Path
import sys

EXPECTED = 'a5a05abb27dc201cbcf97c1762b09304dda42ccf5a4401a9365fb639aa170a66'


def bundle(root, destination):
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
        with target.open('xb') as output:
            output.write(data)
    if digest.hexdigest() != EXPECTED:
        raise SystemExit('Unexpected Bitwarden resources. Refusing to sign.')


if __name__ == '__main__':
    bundle(Path(sys.argv[1]), Path(sys.argv[2]))
