#!/usr/bin/env python3
"""Compare Rustle and Chrome on an identical, isolated local workload (macOS)."""

import argparse
from collections import Counter
import csv
import ctypes
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import secrets
import shutil
import stat
import signal
import statistics
import struct
import subprocess
import tempfile
import threading
import time
from urllib.parse import quote, urlsplit
import urllib.request
import zlib

ROOT = Path(__file__).resolve().parents[2]
PAGE_PATH = re.compile(r"/tab/([1-9][0-9]?)")
NATIVE_PATH = re.compile(r"/native-status/([a-f0-9]{32})")
READY_PATH = re.compile(r"/ready/([1-9][0-9]?)")
TRACE_PATH = re.compile(r"/trace/([1-9][0-9]?)")
TRACE_VALUES = {"script", "load", "decode", "font", "failure_script", "failure_load",
                "failure_decode", "failure_font"}
BOOT = re.compile(r"^[a-f0-9]{32}$")
MIB = 1024**2
CSS = b"""
html { font: 16px -apple-system, sans-serif; background: #eef1f5; color: #15263a }
body { width: 1090px; margin: 20px; }
main { display: grid; grid-template-columns: repeat(3, 346px); gap: 14px; }
article { background: white; padding: 10px; border: 1px solid #acbbc8; border-radius: 9px; }
h1, h2 { margin: 0 0 .4em } p { margin: .55em 0; line-height: 1.45; }
img { display: block; width: 320px; height: 180px; object-fit: cover; }
"""
JS = b"""
'use strict';
const fixturePage = Number(location.pathname.split('/').pop());
let phase = 'script';
const trace = stage => fetch('/trace/'+fixturePage, {
  method:'POST', cache:'no-store', headers:{'Content-Type':'application/json'},
  body:JSON.stringify({stage})
}).catch(() => {});
(async () => {
  const id = fixturePage;
  trace(phase);
  if (document.readyState !== 'complete')
    await new Promise(resolve => addEventListener('load', resolve, {once:true}));
  phase = 'load'; trace(phase);
  await Promise.all([...document.images].map(img => img.decode()));
  phase = 'decode'; trace(phase);
  await document.fonts.ready;
  phase = 'font'; trace(phase);
  const retained = new Uint8Array(1024 * 1024);
  for (let i=0; i<retained.length; i+=4096) retained[i] = (id+i/4096) & 255;
  Object.defineProperty(window, '__rustleBenchRetained', {value:retained});
  const boot = Array.from(crypto.getRandomValues(new Uint8Array(16)),
    b => b.toString(16).padStart(2,'0')).join('');
  const report = () => fetch('/ready/'+id, {
    method:'POST', cache:'no-store', headers:{'Content-Type':'application/json'},
    body:JSON.stringify({boot, visible:document.visibilityState === 'visible',
       viewport:[innerWidth,innerHeight], dpr:devicePixelRatio,
       images:document.images.length,
       retained:window.__rustleBenchRetained.length})
  }).catch(() => {});
  report();
  Object.defineProperty(window, "__rustleBenchReport", {value:report});
  setInterval(report, 1000);
  document.addEventListener('visibilitychange', report);
})().catch(() => trace('failure_'+phase));
"""
DOC = (
    "The station's field notes record temperature, cloud cover and wind each morning. "
    "Volunteers collect samples along the tidal path and label them for the lab."
)


def page(index):
    # The same byte count, DOM, images and allocation sizes on every page.
    cards = "".join(
        '<article><h2>Survey %02d</h2><img src="/assets/image-%d.png" '
        'width="768" height="432" alt="Synthetic test illustration">'
        '<p>%s</p><p>%s</p><ul>%s</ul></article>'
        % (n + 1, n % 6, DOC, DOC, "<li>Notebook sample: measurements checked.</li>" * 6)
        for n in range(36)
    )
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>Field journal {index:02d}</title>"
        '<link rel="stylesheet" href="/assets/page.css">'
        '<script defer src="/assets/page.js"></script>'
        f"</head><body><h1>Field journal {index:02d}</h1><main>{cards}</main></body></html>"
    ).encode("utf-8")


def image(index):
    def chunk(name, data):
        return (
            struct.pack(">I", len(data)) + name + data
            + struct.pack(">I", zlib.crc32(name + data))
        )
    w, h = 768, 432
    data = bytearray()
    for y in range(h):
        data.append(0)
        for x in range(w):
            data.extend(((x * 3 + y + 17 * index) & 255,
                         (x ^ y ^ (31 * index)) & 255,
                         (y * 5 + x // 7 + 23 * index) & 255))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">2I5B", w, h, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(data, 4)) + chunk(b"IEND", b"")
    )


class Fixture:
    def __init__(self, count):
        self.count = count
        self.ids = set(range(1, count + 1))
        self.pages = {i: page(i) for i in self.ids}
        self.assets = {
            "/assets/page.css": ("text/css", CSS),
            "/assets/page.js": ("text/javascript", JS),
        }
        for i in range(6):
            self.assets[f"/assets/image-{i}.png"] = ("image/png", image(i))
        self.lock = threading.Lock()
        self.reset()
        fixture = self

        class LocalServer(ThreadingHTTPServer):
            request_queue_size = 64

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def reply(self, status, content_type="text/plain", body=b""):
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Content-Type-Options", "nosniff")
                self.send_header("Content-Security-Policy",
                                 "default-src 'none'; img-src 'self'; style-src 'self'; "
                                 "script-src 'self'; connect-src 'self'; form-action 'none'; "
                                 "base-uri 'none'; frame-ancestors 'none'")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                match = PAGE_PATH.fullmatch(self.path)
                if match and int(match[1]) in fixture.ids:
                    index = int(match[1])
                    with fixture.lock:
                        fixture.requests[index] += 1
                    self.reply(200, "text/html; charset=utf-8", fixture.pages[index])
                elif self.path in fixture.assets:
                    mime, body = fixture.assets[self.path]
                    self.reply(200, mime, body)
                elif self.path == "/favicon.ico":
                    self.reply(204)
                else:
                    self.reply(404)

            def do_POST(self):
                match = READY_PATH.fullmatch(self.path)
                native = NATIVE_PATH.fullmatch(self.path)
                trace = TRACE_PATH.fullmatch(self.path)
                page = match or trace
                if not native and (not page or int(page[1]) not in fixture.ids):
                    return self.reply(404)
                origin = self.headers.get("Origin")
                if origin is not None and origin != fixture.origin:
                    return self.reply(403)
                try:
                    length = int(self.headers.get("Content-Length", "0"))
                    if not 1 <= length <= 1024:
                        return self.reply(400)
                    data = json.loads(self.rfile.read(length))
                    if native:
                        if origin is not None:
                            return self.reply(403)
                        accepted = fixture.native_receipt(native[1], data)
                        return self.reply(204 if accepted else 400)
                    if trace:
                        if set(data) != {"stage"} or data["stage"] not in TRACE_VALUES:
                            return self.reply(400)
                        with fixture.lock:
                            events = fixture.traces.setdefault(int(trace[1]), set())
                            events.add(data["stage"])
                        return self.reply(204)
                    if set(data) != {"boot", "visible", "viewport", "dpr", "images", "retained"}:
                        return self.reply(400)
                    if not BOOT.fullmatch(data["boot"]) or type(data["visible"]) is not bool:
                        return self.reply(400)
                    if not all(type(x) is int and 0 <= x <= 16384 for x in data["viewport"]):
                        return self.reply(400)
                    if len(data["viewport"]) != 2 or not 0.1 <= data["dpr"] <= 8:
                        return self.reply(400)
                    if data["images"] != 36 or data["retained"] != MIB:
                        return self.reply(400)
                except (ValueError, TypeError, KeyError, AttributeError):
                    return self.reply(400)
                with fixture.lock:
                    index = int(match[1])
                    fixture.generations.setdefault(index, set()).add(data["boot"])
                    fixture.latest[index] = (time.monotonic(), data)
                self.reply(204)

        self.server = LocalServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        self.origin = f"http://127.0.0.1:{self.port}"
        self.urls = [f"{self.origin}/tab/{i}" for i in range(1, count + 1)]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def reset(self, native_dir=None):
        with self.lock:
            self.requests = Counter()
            self.generations = {}
            self.latest = {}
            self.traces = {}
            self.native_dir = native_dir
            self.native_nonce = secrets.token_hex(16) if native_dir else None
            self.native_pid = None
            return self.native_nonce

    def native_receipt(self, nonce, data):
        if not isinstance(data, dict) or type(data.get("pid")) is not int or data["pid"] <= 1:
            return False
        if data.get("v") != 1:
            return False
        fields = set(data)
        if fields == {"v", "pid"}:
            status = "started"
        elif (fields == {"v", "pid", "count", "active", "ready"} and data["count"] == self.count
              and data["active"] == 1 and data["ready"] is True):
            status = "ready"
        else:
            return False
        with self.lock:
            if self.native_nonce is None or not secrets.compare_digest(nonce, self.native_nonce):
                return False
            if (self.native_pid is not None and self.native_pid != data["pid"]
                    or status == "ready" and self.native_pid is None):
                return False
            self.native_pid = data["pid"]
            destination = self.native_dir / f"memory-{status}.json"
            temporary = destination.with_suffix(".tmp")
            temporary.write_text(json.dumps(data) + "\n", encoding="utf-8")
            temporary.replace(destination)
            return True

    def snapshot(self, kind):
        now = time.monotonic()
        with self.lock:
            visits = dict(self.requests)
            stages = {i: sorted(events) for i, events in self.traces.items()}
            records = {
                i: {**data, "heartbeat_age_s": round(now - timestamp, 3),
                    "document_count": len(self.generations[i])}
                for i, (timestamp, data) in self.latest.items()
            }
        errors = []
        if self.ids != set(records):
            errors.append("not_all_fixture_scripts_ready")
        if any(n != 1 for n in visits.values()) or any(r["document_count"] != 1 for r in records.values()):
            errors.append("fixture_reloaded_or_multiple_documents")
        if set(visits) != self.ids:
            errors.append("not_all_fixture_pages_requested")
        if any(r["heartbeat_age_s"] > 12 for r in records.values()):
            errors.append("fixture_heartbeat_stale")
        if not records.get(1, {}).get("visible"):
            errors.append("first_fixture_tab_not_visible")
        # WKWebView document.visibilityState can remain visible when a native view
        # is hidden. Its active-tab index is instead checked via the Rustle status.
        if kind == "chrome" and any(r["visible"] for i, r in records.items() if i != 1):
            errors.append("unexpected_visible_chrome_tab")
        return {"document_requests": visits, "stages": stages, "pages": records, "errors": errors}

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()


def read_json(path, limit=65536):
    with path.open("rb") as file:
        return json.loads(file.read(limit))


def app_info(app):
    app = app.resolve(strict=True)
    with (app / "Contents/Info.plist").open("rb") as file:
        info = plistlib.load(file)
    name = info["CFBundleExecutable"]
    if Path(name).name != name or app.suffix != ".app":
        raise ValueError("Expected a normal .app bundle with a local executable.")
    binary = (app / "Contents/MacOS" / name).resolve(strict=True)
    if not binary.is_relative_to(app) or not os.access(binary, os.X_OK):
        raise ValueError("App executable is unavailable or outside its bundle.")
    return app, binary, str(info.get("CFBundleShortVersionString", "unknown"))


LIBPROC = None


def pid_identity(pid, binary, profile_argument):
    """A PID alone is not ownership. Confirm executable, dedicated argv and birth."""
    global LIBPROC
    if type(pid) is not int or pid <= 1:
        return None
    if LIBPROC is None:
        LIBPROC = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        LIBPROC.proc_pidpath.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32]
        LIBPROC.proc_pidpath.restype = ctypes.c_int
    buf = ctypes.create_string_buffer(4096)
    if LIBPROC.proc_pidpath(pid, buf, len(buf)) <= 0:
        return None
    if Path(os.fsdecode(buf.value)).resolve() != binary:
        return None
    result = subprocess.run(
        ["/bin/ps", "-ww", "-p", str(pid), "-o", "lstart=", "-o", "command="],
        capture_output=True, text=True, timeout=5,
    )
    line = result.stdout.rstrip("\n")
    if result.returncode or len(line) <= 24:
        return None
    argv = line[24:].strip()
    if re.search(r"(?:^|\s)" + re.escape(profile_argument) + r"(?:$|\s)", argv) is None:
        return None
    return line[:24]


# No environment/system HTTP proxy for any local control requests.
class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_args, **_kwargs):
        return None


OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())


def local_get(port, path, limit=512000, *, method="GET"):
    request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", method=method)
    with OPENER.open(request, timeout=2) as response:
        if urlsplit(response.geturl()).netloc != f"127.0.0.1:{port}":
            raise ValueError("Unexpected non-local control response.")
        return response.read(limit)


def chrome_args(profile, fixture):
    return [
        f"--user-data-dir={profile}", "--remote-debugging-port=0",
        "--remote-debugging-address=127.0.0.1", "--window-size=1280,800",
        "--no-first-run", "--no-default-browser-check", "--disable-background-networking",
        "--disable-component-update", "--disable-sync", "--disable-default-apps",
        "--disable-extensions", "--disable-breakpad", "--disable-crash-reporter",
        "--disable-domain-reliability", "--disable-features=MediaRouter,OptimizationHints,Translate,AutofillServerCommunication",
        "--no-proxy-server", "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
        "--new-window", fixture.urls[0],
    ]


def valid_target(value):
    return isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9_-]{1,128}", value) is not None


def chrome_targets(cdp_port, urls):
    data = json.loads(local_get(cdp_port, "/json/list"))
    tabs = [t for t in data if t.get("type") == "page"]
    targets = {t.get("url"): t.get("id") for t in tabs}
    if len(tabs) != len(urls) or set(targets) != set(urls):
        return None
    if not all(valid_target(t) for t in targets.values()):
        return None
    return [targets[url] for url in urls]


def chrome_pid(profile):
    # Read only the dedicated profile's own Chromium singleton lock. Never
    # enumerate existing browser user-data directories or dump process argv.
    label = os.readlink(profile / "SingletonLock")
    number = label.rsplit("-", 1)[-1]
    if number.isdecimal() and len(number) <= 10:
        return int(number)
    return None


def launch(app, arguments, result_dir, log_stem, scratch):
    subprocess.run(
        ["/usr/bin/open", "-n", "-a", str(app),
         "--env", f"TMPDIR={scratch}/",
         "--stdout", str(result_dir / f"{log_stem}.out"),
         "--stderr", str(result_dir / f"{log_stem}.err"),
         "--args", *arguments],
        check=True, timeout=12, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )


class RunError(Exception):
    pass


def wait_until(label, timeout, callback):
    end = time.monotonic() + timeout
    last = None
    while time.monotonic() < end:
        try:
            found = callback()
            if found is not None and found is not False:
                return found
        except (OSError, ValueError, TypeError, KeyError) as exc:
            last = exc
        time.sleep(0.25)
    detail = f" ({type(last).__name__})" if last else ""
    raise RunError(f"{label} timed out{detail}")


def profile_data(path, count):
    status = read_json(path / "memory-ready.json", 4096)
    if (
        status.get("v") != 1 or status.get("ready") is not True or status.get("count") != count
        or status.get("active") != 1 or type(status.get("pid")) is not int
    ):
        return None
    return status


def process_gone(pid):
    result = subprocess.run(
        ["/bin/ps", "-p", str(pid), "-o", "stat="],
        capture_output=True, text=True, timeout=5, check=False,
    )
    stat = result.stdout.strip()
    if result.returncode == 1 and not stat and not result.stderr.strip():
        return True
    # A zombie holds no live browsing processes, even if its PID has not yet
    # been reaped. Failed observation is otherwise not proof of exit.
    return result.returncode == 0 and stat.startswith("Z")


def stop_owned(pid, binary, arg, birth):
    """Never terminate process groups, kill global browser instances, or touch their profiles."""
    if pid_identity(pid, binary, arg) != birth:
        if process_gone(pid):
            return
        raise RunError("Could not reverify the active PID; no PID was signaled.")
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    end = time.monotonic() + 8
    while time.monotonic() < end:
        match = pid_identity(pid, binary, arg)
        if match is None and process_gone(pid):
            return
        if match not in (None, birth):
            raise RunError("PID identity changed during shutdown; no further signal was sent.")
        time.sleep(0.15)
    # Revalidate immediately before signalling anything again.
    if pid_identity(pid, binary, arg) == birth:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            return
        raise RunError("Dedicated browser did not stop cleanly after SIGTERM.")
    if not process_gone(pid):
        raise RunError("Owned shutdown could not be confirmed; no further signal was sent.")


def measure(probe, pid, kind, binary):
    r = subprocess.run([str(probe), str(pid), kind, str(binary)], capture_output=True,
                       timeout=20, check=False)
    if r.returncode != 0:
        raise RunError(f"memprobe failed (exit {r.returncode})")
    value = json.loads(r.stdout)
    if (not isinstance(value, dict) or type(value.get("root_pid")) is not int
        or value["root_pid"] != pid or value.get("kind") != kind
        or type(value.get("complete")) is not bool or not isinstance(value.get("processes"), list)
        or any(not isinstance(row, dict) for row in value["processes"])):
        raise RunError("Invalid memprobe result schema.")
    return value


def complete_probe(value):
    if not isinstance(value, dict) or value.get("complete") is not True:
        return False
    root = value.get("root_pid")
    processes = value.get("processes")
    if (type(root) is not int or root <= 1 or not isinstance(processes, list)
        or any(not isinstance(row, dict) for row in processes)):
        return False
    ids = [p.get("pid") for p in processes]
    if (any(type(pid) is not int or pid <= 1 for pid in ids)
        or root not in ids or len(set(ids)) != len(ids)):
        return False
    allowed = (
        "root", "descendant", "resource_coalition", "responsibility",
        "resource_coalition_and_responsibility",
    )
    for row in processes:
        source = row.get("attribution")
        if source not in allowed or (source == "root") != (row["pid"] == root):
            return False
        if not isinstance(row.get("name"), str) or not row["name"]:
            return False
    for metric in ("physical_footprint_bytes", "rss_bytes"):
        values = [p.get(metric) for p in processes]
        total = value.get("total_" + metric)
        if type(total) is not int or any(type(v) is not int or v <= 0 for v in values):
            return False
        if total != sum(values):
            return False
    return True


def chrome_temp_parent():
    """The caller must explicitly opt into a fresh profile in Darwin's own user temp."""
    raw = subprocess.check_output(
        ["/usr/bin/getconf", "DARWIN_USER_TEMP_DIR"], text=True, timeout=5,
    ).strip()
    candidate = Path(raw).resolve(strict=True)
    info = candidate.stat()
    if (Path("/private/var/folders") not in candidate.parents
        or not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
        or info.st_mode & (stat.S_IWGRP | stat.S_IWOTH)):
        raise ValueError("Cannot verify macOS's private, per-user temporary directory.")
    return candidate


def cleanup_chrome_temp(path, identity):
    info = path.lstat()
    if ((info.st_dev, info.st_ino) != identity or not stat.S_ISDIR(info.st_mode)
        or info.st_uid != os.getuid() or not path.name.startswith("qa-memory-cft-")
        or not shutil.rmtree.avoids_symlink_attacks):
        raise RunError("The dedicated temporary directory identity cannot be verified.")
    shutil.rmtree(path)


def collect(kind, pair, state, result_dir, app, binary, fixture, args):
    temp_root = None
    temp_identity = None
    if kind == "chrome" and args.chrome_profile_temp:
        temp_root = Path(tempfile.mkdtemp(prefix="qa-memory-cft-", dir=chrome_temp_parent()))
        verified = temp_root.stat()
        temp_identity = (verified.st_dev, verified.st_ino)
        profile = temp_root / "profile"
        profile.mkdir(mode=0o700)
    else:
        profile = Path(tempfile.mkdtemp(prefix=f"qa-memory-{kind}-", dir=state))
    run = {
        "kind": kind, "pair": pair, "profile": temp_root.name if temp_root else profile.name,
        "profile_storage": "macos_private_temporary_directory" if temp_root else "project_local",
        "pid": None, "status": "invalid", "errors": [], "samples": [],
        "started_utc": datetime.now(timezone.utc).isoformat(),
    }
    cdp_port = None
    identity = None
    profile_arg = str(profile) if kind == "rustle" else f"--user-data-dir={profile}"
    nonce = fixture.reset(profile if kind == "rustle" else None)
    scratch = (temp_root or result_dir) / "tmp"
    scratch.mkdir(mode=0o700, exist_ok=True)
    log_stem = f"pair-{pair}-{kind}"
    try:
        if kind == "rustle":
            launch(app, ["--memory-benchmark", str(profile), str(fixture.port),
                         str(fixture.count), nonce], result_dir, log_stem, scratch)
            def rustle_pid():
                for name in ("memory-started.json", "memory-ready.json"):
                    try:
                        status = read_json(profile / name, 4096)
                        if status.get("v") == 1 and type(status.get("pid")) is int:
                            return status["pid"]
                    except (OSError, ValueError, AttributeError):
                        continue
                return None
            run["pid"] = wait_until("Rustle instance identity file", args.ready_timeout, rustle_pid)
        else:
            launch(app, chrome_args(profile, fixture), result_dir, log_stem, scratch)
            run["pid"] = wait_until("Chrome for Testing dedicated singleton lock", 20,
                                     lambda: chrome_pid(profile))

        pid = run["pid"]
        identity = wait_until(f"{kind} dedicated process identity", 10,
                              lambda: pid_identity(pid, binary, profile_arg))
        if kind == "rustle":
            state_ready = wait_until("Rustle native tab readiness", args.ready_timeout,
                                     lambda: profile_data(profile, fixture.count))
            if state_ready["pid"] != pid:
                raise RunError("Rustle native readiness PID does not match the launched app.")
        else:
            def cdp_ready():
                if process_gone(pid):
                    raise RunError("The dedicated Chrome for Testing process exited during startup.")
                text = (profile / "DevToolsActivePort").read_text(encoding="utf-8")
                port = int(text.splitlines()[0]) if text.splitlines() else 0
                return port if 0 < port < 65536 else None
            print("Chrome for Testing: waiting for normal startup and loopback control.", flush=True)
            cdp_port = wait_until("Chrome loopback control", args.ready_timeout, cdp_ready)
            first = wait_until("Chrome first exact target", args.ready_timeout,
                               lambda: chrome_targets(cdp_port, fixture.urls[:1]))[0]
            wait_until("Chrome tab 1 hydrated", args.ready_timeout,
                       lambda: 1 in fixture.snapshot(kind)["pages"])
            # Create each next target directly at its expected URL, avoiding
            # Chrome deferring a batch of startup background tabs.
            for index, url in enumerate(fixture.urls[1:], 2):
                new = json.loads(local_get(cdp_port, "/json/new?" + quote(url, safe=""), method="PUT"))
                target = new.get("id")
                if not valid_target(target):
                    raise RunError("Chrome created a target without a usable target ID.")
                local_get(cdp_port, f"/json/activate/{target}", 4096)
                wait_until(f"Chrome tab {index} hydrated", args.ready_timeout,
                           lambda: index in fixture.snapshot(kind)["pages"])
            targets = wait_until("Chrome exact target set", args.ready_timeout,
                                 lambda: chrome_targets(cdp_port, fixture.urls))
            if targets[0] != first:
                raise RunError("Chrome replaced the initial page target.")
            local_get(cdp_port, f"/json/activate/{first}", 4096)

        def all_ready():
            snapshot = fixture.snapshot(kind)
            if not snapshot["errors"]:
                return snapshot
            if "fixture_reloaded_or_multiple_documents" in snapshot["errors"]:
                raise RunError("Fixture reloaded or opened twice; run is invalid.")
            return None

        run["initial_readiness"] = wait_until("Every workload page reporting ready", args.ready_timeout, all_ready)
        warm_start = time.monotonic()
        for sample_id in range(args.samples):
            scheduled = warm_start + args.warmup + sample_id * args.sample_spacing
            time.sleep(max(0, scheduled - time.monotonic()))
            if pid_identity(pid, binary, profile_arg) != identity:
                raise RunError("Browser ended or changed identity before sampling.")
            targets_ok = (
                chrome_targets(cdp_port, fixture.urls) is not None if kind == "chrome"
                else profile_data(profile, fixture.count) == state_ready
            )
            before = fixture.snapshot(kind)
            sample_start = time.monotonic()
            raw = measure(args.memprobe, pid, kind, binary)
            probe_seconds = time.monotonic() - sample_start
            after = fixture.snapshot(kind)
            errors = sorted(set(before["errors"] + after["errors"]))
            if not targets_ok:
                errors.append("native_or_cdp_tab_count_changed")
            if sample_start - scheduled > max(1.0, args.sample_spacing):
                errors.append("sample_missed_scheduled_interval")
            if not complete_probe(raw):
                errors.append("incomplete_process_attribution_or_metrics")
            run["samples"].append({
                "number": sample_id + 1,
                "since_ready_s": round(sample_start - warm_start, 3),
                "probe_s": round(probe_seconds, 3),
                "readiness_before": before, "readiness_after": after,
                "memory": raw, "valid": not errors, "errors": errors,
            })
        if all(sample["valid"] for sample in run["samples"]):
            run["status"] = "valid"
    except (RunError, OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, IndexError) as exc:
        run["errors"].append(str(exc))
        run["failure_readiness"] = fixture.snapshot(kind)
    finally:
        confirmed_exit = False
        if run["pid"] and identity:
            try:
                stop_owned(run["pid"], binary, profile_arg, identity)
                confirmed_exit = True
            except (RunError, OSError, subprocess.SubprocessError) as exc:
                run["errors"].append(f"teardown: {exc}")
                run["status"] = "invalid"
        else:
            run["errors"].append(f"Could not verify a launched {kind} root for teardown; no PID was signaled.")
        if temp_root:
            if confirmed_exit:
                try:
                    cleanup_chrome_temp(temp_root, temp_identity)
                    run["profile_cleanup"] = "removed"
                except (OSError, RunError) as exc:
                    run["errors"].append(f"teardown: {exc}")
                    run["status"] = "invalid"
            else:
                run["profile_cleanup"] = "preserved_unverified_exit"
        run["finished_utc"] = datetime.now(timezone.utc).isoformat()
    return run


def dump(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def med(run, metric):
    return statistics.median(s["memory"]["total_" + metric] for s in run["samples"]) / MIB


def reports(result_dir, data):
    dump(result_dir / "benchmark.json", data)
    with (result_dir / "processes.csv").open("w", encoding="utf-8", newline="") as handle:
        writer = csv.writer(handle)
        writer.writerow(["pair", "browser", "sample", "sample_valid", "pid", "process", "attribution",
                         "physical_footprint_bytes", "rss_bytes"])
        for run in data["runs"]:
            for s in run["samples"]:
                for p in s["memory"]["processes"]:
                    writer.writerow([
                        run["pair"], run["kind"], s["number"], s["valid"], p.get("pid"), p.get("name"),
                        p.get("attribution"), p.get("physical_footprint_bytes"), p.get("rss_bytes"),
                    ])
    lines = ["# Rustle / Chrome local memory benchmark", "",
             f"{data['machine']} · Rustle {data['versions'].get('rustle', 'not run')} · "
             f"Chrome for Testing {data['versions'].get('chrome', 'not run')}",
             f"{data['tabs']} same-origin local tabs per browser; tab 1 selected; "
             f"{data['warmup_s']} s warmup, {data['samples']} samples spaced {data['sample_spacing_s']} s.",
             "Summed RSS can count shared pages more than once. Physical footprint and RSS are not interchangeable.",
             "Page viewport/DPR, workload liveness, process attribution and invalid samples are in benchmark.json.",
             "", "| Pair | Browser | Status | Valid samples |", "|---:|---|---|---:|"]
    for run in data["runs"]:
        lines.append(f"| {run['pair']} | {run['kind']} | {run['status']} | "
                     f"{sum(s['valid'] for s in run['samples'])}/{data['samples']} |")
    if (len(data["runs"]) == data["pairs"] * 2 and data["pairs"] >= 2
        and data["pairs"] % 2 == 0 and all(
        r["status"] == "valid" for r in data["runs"]
    )):
        lines += ["", "## Observed comparison on this fixture (MiB)",
                  "Medians within each run; paired across order-balanced runs.", "",
                  "| Pair | Rustle footprint | Chrome footprint | Rustle RSS | Chrome RSS |",
                  "|---:|---:|---:|---:|---:|"]
        for pair in range(1, data["pairs"] + 1):
            a = next(r for r in data["runs"] if r["pair"] == pair and r["kind"] == "rustle")
            b = next(r for r in data["runs"] if r["pair"] == pair and r["kind"] == "chrome")
            lines.append(f"| {pair} | {med(a,'physical_footprint_bytes'):.1f} | "
                         f"{med(b,'physical_footprint_bytes'):.1f} | {med(a,'rss_bytes'):.1f} | {med(b,'rss_bytes'):.1f} |")
        lines += ["", "| Browser | Footprint median (range) | RSS median (range) |", "|---|---:|---:|"]
        for kind, name in (("rustle", "Rustle"), ("chrome", "Chrome for Testing")):
            runs = [r for r in data["runs"] if r["kind"] == kind]
            fp = [med(r, "physical_footprint_bytes") for r in runs]
            rss = [med(r, "rss_bytes") for r in runs]
            lines.append(f"| {name} | {statistics.median(fp):.1f} ({min(fp):.1f}–{max(fp):.1f}) | "
                         f"{statistics.median(rss):.1f} ({min(rss):.1f}–{max(rss):.1f}) |")
        differences = [
            med(next(r for r in data["runs"] if r["pair"] == pair and r["kind"] == "rustle"),
                "physical_footprint_bytes")
            - med(next(r for r in data["runs"] if r["pair"] == pair and r["kind"] == "chrome"),
                  "physical_footprint_bytes")
            for pair in range(1, data["pairs"] + 1)
        ]
        lines += ["", f"Median paired physical-footprint difference (Rustle − Chrome for Testing): "
                  f"{statistics.median(differences):+.1f} MiB."]
        lines += ["", "These observations are limited to this machine, workload and browser versions."]
    else:
        lines += ["", "**No comparative headline.** A complete comparison needs at least two paired runs, "
                  "balanced order, equivalent loaded pages, complete attributed metrics, and no invalid runs."]
    (result_dir / "SUMMARY.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rustle-app", type=Path, help="Rustle benchmark .app bundle")
    parser.add_argument("--chrome-app", type=Path,
                        help="official Chrome for Testing .app bundle; required for a comparison")
    parser.add_argument("--chrome-profile-temp", action="store_true",
                        help="opt in to an isolated CfT profile in the macOS user temp directory")
    parser.add_argument("--only", choices=("rustle", "chrome"),
                        help="collect diagnostics for just one browser; never report a comparison")
    parser.add_argument("--memprobe", type=Path, required=True)
    parser.add_argument("--tabs", type=int, choices=range(10, 21), default=15, metavar="10..20")
    parser.add_argument("--start-with", choices=("rustle", "chrome"), default="rustle",
                        help="first browser in the order-balanced paired series")
    parser.add_argument("--pairs", type=int, choices=range(1, 9), default=4, metavar="1..8")
    parser.add_argument("--warmup", type=int, choices=range(5, 61), default=15, metavar="5..60")
    parser.add_argument("--samples", type=int, choices=range(3, 16), default=5, metavar="3..15")
    parser.add_argument("--sample-spacing", type=int, choices=range(1, 16), default=2, metavar="1..15")
    parser.add_argument("--ready-timeout", type=int, choices=range(10, 181), default=60, metavar="10..180")
    args = parser.parse_args()
    if platform.system() != "Darwin":
        parser.error("Benchmark requires macOS and the Mac memory probe.")
    try:
        selected = (args.only,) if args.only else ("rustle", "chrome")
        paths = {"rustle": args.rustle_app, "chrome": args.chrome_app}
        if any(paths[k] is None for k in selected):
            raise ValueError("Supply the app bundle for each selected browser.")
        apps = {k: app_info(paths[k]) for k in selected}
        if "chrome" in apps and (apps["chrome"][0].name != "Google Chrome for Testing.app"
                                 or apps["chrome"][1].name != "Google Chrome for Testing"):
            raise ValueError("Use the official Chrome for Testing app, not ordinary Chrome.")
        args.memprobe = args.memprobe.resolve(strict=True)
        if not args.memprobe.is_file() or not os.access(args.memprobe, os.X_OK):
            raise ValueError("The memory probe is not executable.")
        state = ROOT / ".stage8-local"
        state.mkdir(mode=0o700, exist_ok=True)
        if state.is_symlink() or not state.is_dir():
            raise ValueError("Unsafe .stage8-local path.")
        result_dir = Path(tempfile.mkdtemp(prefix="qa-memory-results-", dir=state))
    except (OSError, ValueError, KeyError, plistlib.InvalidFileException) as exc:
        parser.error(str(exc))
    fixture = Fixture(args.tabs)
    data = {
        "version": 1, "machine": f"macOS {platform.mac_ver()[0]} {platform.machine()}",
        "versions": {k: v[2] for k, v in apps.items()},
        "tabs": args.tabs, "pairs": args.pairs, "mode": args.only or "paired", "warmup_s": args.warmup,
        "chrome_profile_temp": args.chrome_profile_temp,
        "samples": args.samples, "sample_spacing_s": args.sample_spacing,
        "order": [], "runs": [],
    }
    print(f"Local results: {result_dir.relative_to(ROOT)}", flush=True)
    try:
        for pair in range(1, args.pairs + 1):
            start_order = ("rustle", "chrome") if args.start_with == "rustle" else ("chrome", "rustle")
            order = (args.only,) if args.only else (start_order if pair % 2 else start_order[::-1])
            data["order"].append(order)
            for kind in order:
                run = collect(kind, pair, state, result_dir, *apps[kind][:2], fixture, args)
                data["runs"].append(run)
                reports(result_dir, data)
                print(f"Pair {pair}, {kind}: {run['status']}; "
                      f"{sum(s['valid'] for s in run['samples'])}/{args.samples} valid samples", flush=True)
                # No overlap and no repeat of a failed or consent-blocked startup.
                if not run["samples"] or any(
                    "teardown:" in e or "no PID was signaled" in e for e in run["errors"]
                ):
                    return 1
                time.sleep(2)
    finally:
        fixture.close()
        reports(result_dir, data)
    return 0 if all(r["status"] == "valid" for r in data["runs"]) else 1


if __name__ == "__main__":
    raise SystemExit(main())
