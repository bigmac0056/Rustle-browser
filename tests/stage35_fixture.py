#!/usr/bin/env python3
"""Stage 3.5 loopback fixtures: static pages and tiny HTTP rule snapshots."""

import argparse
from collections import Counter
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from threading import Lock
from time import sleep
from urllib.parse import urlsplit

HOSTS = ("127.0.0.1", "localhost")
LIST = b"""[Adblock Plus 2.0]
! Rustle Stage 3.5 fixture; not an Internet filter list.
/aclib.js$script
/rustle-blocked.js$script
##.ADBAR
127.0.0.1##+js(rustle-stage35-marker)
"""
EASYLIST_FIXTURE = b"""[Adblock Plus 2.0]
! Minimal test-only EasyList-shaped subset.
/aclib.js$script
##.ADBAR
"""
CUSTOM_FIXTURE = b"""[Adblock Plus 2.0]
! Minimal test-only custom subset.
/rustle-blocked.js$script
127.0.0.1##+js(rustle-stage35-marker)
"""
SCRIPTS = {
    "/aclib.js": b"window.rustleStage35AclibRan = true;\n",
    "/rustle-blocked.js": b"window.rustleStage35TargetedRan = true;\n",
    "/rustle-positive.js": b"window.rustleStage35PositiveRan = true;\n",
}
LISTS = {
    "/lists/fixture.txt": LIST,
    "/lists/easylist.txt": EASYLIST_FIXTURE,
    "/lists/custom.txt": CUSTOM_FIXTURE,
    "/lists/fail.txt": b"",
    "/lists/one-good-then-fail.txt": LIST,
}
CSP = (
    "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'unsafe-inline'; "
    "connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
)
PAGE = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Rustle Stage 3.5 Adblock Fixture</title>
<script>
window.rustleStage35EarlyRead = window.rustleStage35DocStart === true;
window.rustleStage35AfterLoad = false;
window.rustleStage35Observation = () => {
    const ad = document.getElementById("ad");
    return {
        href: location.href,
        generation: GENERATION_MARKER,
        aclibRan: window.rustleStage35AclibRan === true,
        targetedRan: window.rustleStage35TargetedRan === true,
        positiveRan: window.rustleStage35PositiveRan === true,
        cosmeticHidden: ad !== null && getComputedStyle(ad).display === "none",
        scriptletEarly: window.rustleStage35EarlyRead === true,
        afterLoad: window.rustleStage35AfterLoad === true
    };
};
window.addEventListener("load", () => {
    window.rustleStage35AfterLoad = true;
    const report = document.getElementById("network");
    report.textContent = JSON.stringify(window.rustleStage35Observation());
});
</script>
<script src="/aclib.js"></script>
<script src="/rustle-blocked.js"></script>
<script src="/rustle-positive.js"></script>
<style>
body { font: 17px system-ui; margin: 22px; }
#ad { display: block; padding: 7px; border: 1px solid #a44835; }
#network { white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
</head>
<body><main>
<h1>Rustle Stage 3.5 Adblock Fixture</h1>
<p id="generation" data-generation="GENERATION_MARKER">Generation: GENERATION_MARKER</p>
<p id="ad" class="ADBAR rustle-adblock-probe">Rustle test advertisement</p>
<p id="positive-control">Rustle positive control</p>
<p id="network" role="status">Waiting for the window load event</p>
<p><a id="other-host" href="OTHER_HOST_MARKER">Same probe on the other loopback host</a></p>
</main></body></html>
"""


class FixtureServer(ThreadingHTTPServer):
    def __init__(self, port):
        super().__init__(("127.0.0.1", port), FixtureHandler)
        self.by_host = {host: Counter() for host in HOSTS}
        self.total_pages = 0
        self.lock = Lock()


class FixtureHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        try:
            host = urlsplit("//" + self.headers.get("Host", "")).hostname
            target = urlsplit(self.path)
        except ValueError:
            self.respond(HTTPStatus.BAD_REQUEST, b"Invalid test request\n")
            return
        if host not in HOSTS or target.scheme or target.netloc:
            self.respond(HTTPStatus.BAD_REQUEST, b"Loopback host required\n")
            return
        path = target.path
        if path == "/status":
            with self.server.lock:
                body = json.dumps(
                    {"by_host": self.server.by_host, "total_pages": self.server.total_pages},
                    sort_keys=True,
                ).encode("utf-8")
            self.respond(HTTPStatus.OK, body, "application/json; charset=utf-8")
            return
        is_page = path in ("/", "/probe")
        is_redirect = path == "/redirect-other"
        if not (is_page or is_redirect or path in SCRIPTS or path in LISTS):
            self.respond(HTTPStatus.NOT_FOUND, b"Not found\n")
            return
        with self.server.lock:
            self.server.by_host[host][path] += 1
            visits = self.server.by_host[host][path]
            if is_page:
                self.server.total_pages += 1
            generation = self.server.total_pages
        if is_redirect:
            other = HOSTS[1] if host == HOSTS[0] else HOSTS[0]
            self.respond(
                HTTPStatus.FOUND,
                b"",
                headers={"Location": f"http://{other}:{self.server.server_port}/probe"},
            )
        elif is_page:
            other = HOSTS[1] if host == HOSTS[0] else HOSTS[0]
            body = PAGE.replace("GENERATION_MARKER", str(generation)).replace(
                "OTHER_HOST_MARKER", f"http://{other}:{self.server.server_port}{path}"
            )
            self.respond(HTTPStatus.OK, body.encode("utf-8"), "text/html; charset=utf-8")
        elif path in SCRIPTS:
            self.respond(HTTPStatus.OK, SCRIPTS[path], "application/javascript; charset=utf-8")
        elif path == "/lists/fail.txt" or (
            path == "/lists/one-good-then-fail.txt" and visits > 1
        ):
            self.respond(
                HTTPStatus.SERVICE_UNAVAILABLE, b"Intentional Stage 3.5 fixture refresh failure\n"
            )
        else:
            if path == "/lists/one-good-then-fail.txt":
                # Leave time for the native replay to observe the preparation UI.
                sleep(1.2)
            self.respond(HTTPStatus.OK, LISTS[path])

    def respond(self, status, body, mime="text/plain; charset=utf-8", headers=None):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", CSP)
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        if body:
            self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=0, help="IPv4 loopback port; 0 allocates one")
    options = parser.parse_args()
    if not 0 <= options.port <= 65535:
        parser.error("--port must be in 0..65535")
    with FixtureServer(options.port) as server:
        print(f"RUSTLE_STAGE35_FIXTURE=http://127.0.0.1:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
