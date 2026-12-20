"""Build WebKit resources or a disposable fixture from a pinned Bitwarden release."""
from pathlib import Path
import hashlib
import argparse
import zipfile

base = Path(__file__).resolve().parents[2] / '.stage1-local/ext-qa'
archive = base / 'bit-dist-chrome-2026.11.2.zip'
digest = '598be98b9bcefe08f8b6f717608b6c3351f177edcaa0a013d4fc5aeb17103ef2'
parser = argparse.ArgumentParser()
parser.add_argument('--manager', action='store_true')
parser.add_argument('--oss-dir', type=Path, help='Prepare the pinned public release in a temporary directory')
args = parser.parse_args()
manager = args.manager
if args.oss_dir:
    if not manager:
        parser.error('--oss-dir requires --manager')
    base = args.oss_dir
    archive = base / 'oss-dist-chrome-2026.11.2.zip'
    digest = 'cc2b928a0eb132266b60f495a672e3f3e46b5900b0033ce13546beb49004c28d'
dest = base / ('manager-v3' if manager else 'compat')
with archive.open('rb') as src:
    if hashlib.sha256(src.read()).hexdigest() != digest:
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

if manager:
    # WebKit exposes DOM windows via getViews even in the MV3 worker.
    # Reading their location on its timer crashes WebContent. Use Bitwarden's
    # existing no-getViews fallback in the worker only, as on Chromium MV3.
    views = b'void 0===chrome.extension.getViews?[]:chrome.extension.getViews(e)'
    if code.count(views) != 1:
        raise SystemExit('Unexpected worker view lookup')
    code = code.replace(views, b'[]')
    # In this WebKit build, starting SignalR in an MV3 worker blocks the
    # extension process in WorkerThreadableWebSocketChannel. Leave manual
    # sync enabled. This observable never reports a connection or a message.
    start = b'return new pe(i=>{const r=this.hubConnectionBuilderFactory().withUrl(t+"/hub",'
    if args.oss_dir:
        start = start.replace(b'new pe(', b'new te(')
    end = b'}randomReconnectTime(){'
    if code.count(start) != 1 or code.count(end) != 1:
        raise SystemExit('Unexpected notification client')
    first = code.index(start)
    last = code.index(end, first)
    worker.write_bytes(code[:first] + start.split(b'(')[0] + b'(()=>{})' + code[last:])

    # Default only the optional introduction to dismissed on a fresh install.
    # Keep the normal login route and all authentication checks intact.
    popup = dest / 'assets/popup/app.js'
    source = popup.read_bytes()
    intro = b'this.introCarouselState$=this.introCarouselState.state$.pipe((0,b.T)(e=>null!=e&&e))'
    if args.oss_dir:
        intro = intro.replace(b'b.T', b'pi.T')
    if source.count(intro) != 1:
        raise SystemExit('Unexpected welcome carousel')
    popup.write_bytes(source.replace(intro, intro.replace(b'null!=e&&e', b'null==e||e')))

    # TypeScript explicit resource management needs these symbols before
    # either bundle initializes. Never inject the polyfill into site scripts.
    poly = (b'for(const key of ["dispose","asyncDispose"]){if(!Symbol[key])'
            b'Object.defineProperty(Symbol,key,{value:Symbol("Symbol."+key)});}\n')
    for file in (worker, dest / 'assets/popup/vendor.js'):
        file.write_bytes(poly + file.read_bytes())
    raise SystemExit(0)

# Test the worker's dynamic injection, not just the manifest's trigger.
# This branch is used only by the disposable loopback fixture.
scripts = list((dest / 'content').glob('bootstrap-autofill*.js'))
if not scripts:
    raise SystemExit('No autofill bootstrap scripts')
for path in scripts:
    with path.open('ab') as script:
        script.write(b"""
if (location.hostname === 'localhost') {
  const mark = () => { document.documentElement.dataset.labScript = 'loaded'; };
  if (document.documentElement) mark();
  else document.addEventListener('DOMContentLoaded', mark, {once:true});
}
""")
