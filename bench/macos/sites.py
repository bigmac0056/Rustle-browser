"""Exercise real tabs in a fresh debug .app, measuring only fixed loopback content."""
import argparse
import base64
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import secrets
import subprocess
import threading
import time

import benchmark as bench

PAGE = b"""<!doctype html><meta charset=utf-8><title>Journal</title>
<link rel="icon" href="/icon.png"><script src="/rustle-blocked.js"></script>
<style>body{font:16px system-ui} article{display:flex;gap:20px} img{width:240px}</style>
<div class=ADBAR>test</div><main><form><input></form></main>
<script src="/site.js"></script>"""
SCRIPT = b"""
const id = Number(location.pathname.split('/').pop());
const main = document.querySelector('main'), input = document.querySelector('input');
input.value = 'fixture';
for (let i=0;i<40;i++) {
    const article = main.appendChild(document.createElement('article'));
    const img = article.appendChild(new Image(240,135));
    img.src='/image.png';
    article.append('Field journal: sample measurements collected every day. '.repeat(8));
}
if (id % 3 === 0) history.pushState(null, '', '#entry');
document.title = 'Field journal '+id;
const content = Promise.all([...document.images].map(img => img.decode())).then(async () => {
    await document.fonts.ready;
    return performance.now();
});
let ready = false;
window.checkSite = n => n === id && ready && input.value === 'fixture'
    && (id%3 !== 0 || location.hash === '#entry') && !window.ad
    && getComputedStyle(document.querySelector('.ADBAR')).display==='none';
addEventListener('load', () => setTimeout(async () => {
    const nav = performance.getEntriesByType('navigation')[0];
    const times = [nav.domContentLoadedEventEnd, await content, nav.loadEventEnd];
    ready = true;
    fetch('/timing/'+id,{method:'POST',body:JSON.stringify([...times,checkSite(id),innerWidth,innerHeight,devicePixelRatio])});
},0));
"""


def server():
    # Sufficiently large to see the cost of retaining converted rules.
    rules = ('[Adblock Plus 2.0]\n/rustle-blocked.js$script\n##.ADBAR\n' +
             ''.join(f'||ad{i:05}.example.invalid^$script,image\n' for i in range(24000)) +
             ''.join(f'##.promo{i:05}\n' for i in range(6000))).encode()
    assets = {'/lists/fixture.txt': ('text/plain', rules),
              '/site.js': ('text/javascript', SCRIPT),
              '/rustle-blocked.js': ('text/javascript', b'window.ad = true;'),
              '/icon.png': ('image/png', (bench.ROOT / 'crates/rustle/assets/rustle-32.png').read_bytes()),
              '/image.png': ('image/png', bench.image(0))}
    clip = subprocess.check_output([
        'ffmpeg', '-v', 'error', '-f', 'lavfi', '-i', 'testsrc2=size=128x72:rate=12',
        '-f', 'lavfi', '-i', 'anullsrc=r=44100:cl=stereo', '-t', '4', '-c:v', 'libx264',
        '-c:a', 'aac', '-movflags', 'frag_keyframe+empty_moov', '-f', 'mp4', 'pipe:1'])
    media = b'<video playsinline preload="metadata" src="data:video/mp4;base64,' + base64.b64encode(clip) + b'"></video>'
    visits, reports = Counter(), {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if re.fullmatch(r'/site/([1-9]|1[0-9]|20)', self.path):
                kind, body = 'text/html', PAGE
                if self.path == '/site/2':
                    body += media
            elif self.path in assets:
                kind, body = assets[self.path]
            else:
                return self.send_error(404)
            with lock:
                visits[self.path] += 1
            self.send_response(200)
            self.send_header('Content-Type', kind)
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Content-Security-Policy', "default-src 'self'; style-src 'unsafe-inline'; media-src data:; form-action 'none'")
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            m = re.fullmatch(r'/timing/([1-9]|1[0-9]|20)', self.path)
            length = int(self.headers.get('Content-Length', '0'))
            if not m or not 0 < length <= 256:
                return self.send_error(400)
            data = json.loads(self.rfile.read(length))
            if not (isinstance(data, list) and len(data) == 7 and data[3] is True and
                    all(type(v) in (float, int) and 0 < v < 120000 for v in data[:3]+data[4:])):
                return self.send_error(400)
            with lock:
                reports.setdefault(int(m[1]), []).append(data)
            self.send_response(204)
            self.end_headers()

    lock = threading.Lock()
    ThreadingHTTPServer.request_queue_size = 64
    http = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=http.serve_forever, daemon=True).start()
    return http, visits, reports


def validate(log, samples, reports, visits, quick):
    if not any(l.startswith('SITE ') and json.loads(l[5:])['phase'] == 'done'
               for l in log.read_text().splitlines()):
        raise RuntimeError('early exit')
    if (set(reports) != set(range(1, 21)) or visits['/rustle-blocked.js'] or
            any(len(v) != 1 or visits[f'/site/{i}'] != 1 for i, v in reports.items())):
        raise ValueError('incomplete, reloaded or unfiltered workload')
    lines = log.read_text().splitlines()
    if ('MEDIA true' not in lines or sum(l.startswith('SWITCH ') for l in lines) != 120 or
            sorted(int(l.split()[1]) for l in lines if l.startswith('FINISH ')) != list(range(1, 21))):
        raise ValueError('media, navigation or state check failed')
    if not quick:
        for tag in ('idle1', 'idle10', 'idle20', 'closed1'):
            group = [s for s in samples if s['phase'] == tag and s['age'] >= (30 if tag == 'closed1' else 2)]
            if len(group) < (1 if tag == 'closed1' else 5) or not all(bench.complete_probe(s['raw']) for s in group):
                raise ValueError(f'incomplete sample group {tag}')


def run(app, probe, out, quick):
    app = app.resolve(strict=True)
    binary = app / 'Contents/MacOS/Rustle'
    out.mkdir(parents=True, exist_ok=False)
    http, visits, reports = server()
    origin = f'http://127.0.0.1:{http.server_port}'
    key = 'qa-adblock-' + secrets.token_hex(8)
    log = out / 'events'
    pid = birth = None
    samples = []
    phase = ''
    try:
        subprocess.run(['/usr/bin/open', '-n', '-a', app, '--env', f'RUSTLE_STATE_KEY={key}',
                        '--env', f'TMPDIR={out}/', '--stdout', log, '--stderr', out/'stderr',
                        *(['--env', 'SITE_QUICK=1'] if quick else []),
                        '--args', '--adblock-fixture', origin], check=True, timeout=10)
        deadline = time.monotonic() + 150
        bench.wait_until("output", 10, log.exists)
        with log.open() as stream:
            next_sample = float('inf')
            while time.monotonic() < deadline:
                line = stream.readline()
                now = time.monotonic()
                if line.startswith('PID '):
                    pid = int(line.split()[1])
                    birth = bench.pid_identity(pid, binary, origin)
                    if not birth:
                        raise RuntimeError('unverified PID')
                    phase, start, next_sample = 'startup', now, now
                elif line.startswith('SITE '):
                    event = json.loads(line[5:])
                    phase = event['phase'] + str(event['views'])
                    print(phase, flush=True)
                    if phase == 'done1':
                        break
                    start = now
                    next_sample = now if event['phase'] in ('closed', 'idle', 'ready', 'burst') else float('inf')
                elif not line:
                    if pid and bench.process_gone(pid):
                        break  # validate the final flushed marker below
                    if now >= next_sample:
                        raw = bench.measure(probe, pid, 'rustle', binary)
                        samples.append(dict(phase=phase, age=now-start, raw=raw))
                        next_sample = now + (1 if phase.startswith('idle') else .5)
                        if phase == 'closed1':
                            next_sample = start + next(x for x in (1, 5, 15, 30, 60) if x > now-start+.25)
                    time.sleep(.025)
            else:
                raise RuntimeError('timeout')
        bench.wait_until('clean exit', 5, lambda: bench.process_gone(pid))
        validate(log, samples, reports, visits, quick)
        (out / 'valid').touch()
    finally:
        http.shutdown()
        http.server_close()
        bench.dump(out/'data.json', dict(samples=samples, reports=reports, visits=visits))
        if birth and not bench.process_gone(pid):
            bench.stop_owned(pid, binary, origin, birth)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('app', type=Path)
    parser.add_argument('memprobe', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--quick', action='store_true')
    args = parser.parse_args()
    run(args.app, args.memprobe.resolve(), args.output.resolve(), args.quick)
