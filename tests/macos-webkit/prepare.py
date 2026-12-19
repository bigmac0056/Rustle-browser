"""Build a disposable compatibility fixture from a pinned Bitwarden release."""
from pathlib import Path
import hashlib
import zipfile

base = Path(__file__).resolve().parents[2] / '.stage1-local/ext-qa'
archive = base / 'bit-dist-chrome-2026.11.2.zip'
digest = '598be98b9bcefe08f8b6f717608b6c3351f177edcaa0a013d4fc5aeb17103ef2'
dest = base / 'compat'
with archive.open('rb') as src:
    if hashlib.file_digest(src, 'sha256').hexdigest() != digest:
        raise SystemExit('Unexpected Bitwarden archive')
    dest.mkdir(mode=0o700)
    with zipfile.ZipFile(src) as bundle:
        bundle.extractall(dest)

# WebKit understands the world names, but lacks the Chrome enum object.
# Keep MAIN and ISOLATED distinct. Never redirect execution between them.
worker = dest / 'background.js'
code = worker.read_bytes()
for world, expected in [(b'ISOLATED', 2), (b'MAIN', 1)]:
    reference = b'chrome.scripting.ExecutionWorld.' + world
    if code.count(reference) != expected:
        raise SystemExit('Unexpected extension build')
    code = code.replace(reference, b'"' + world + b'"')
worker.write_bytes(code)

# Test instrumentation after the manifest content script; does not inspect forms or credentials.
with (dest / 'content/trigger-autofill-script-injection.js').open('ab') as script:
    script.write(b"""
if (location.hostname === 'localhost') {
  const mark = () => { document.documentElement.dataset.labScript = 'loaded'; };
  if (document.documentElement) mark();
  else document.addEventListener('DOMContentLoaded', mark, {once:true});
}
""")
