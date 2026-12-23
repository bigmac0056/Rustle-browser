#!/usr/bin/env python3
"""Loopback-only Rustle navigation fixture; never reads or serves disk files."""

import argparse
import json
from collections import Counter
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Lock
from urllib.parse import urlsplit

MARKER = "rustle-stage2-needle"
FIRST = f"""
<h1>Rustle Stage 2 First</h1>
<p>{MARKER}</p>
<p>Another occurrence: {MARKER}</p>
<label>Keyboard focus <input id="focus" type="text" autocomplete="off"></label>
<nav>
<a id="second" href="/second">Second page</a>
<a id="redirect" href="/redirect">Redirect to second</a>
<a id="popup" href="/popup" target="_blank" rel="noopener">Open target blank</a>
<a id="download-one" href="/download/one/fixture.txt">Download fixture one</a>
<a id="download-two" href="/download/two/fixture.txt">Download fixture two</a>
</nav>
"""
SECOND = f"""
<h1>Rustle Stage 2 Second</h1>
<p>{MARKER}</p>
<label>Keyboard focus <input id="focus" type="text" autocomplete="off"></label>
<a id="first" href="/first">First page</a>
"""
POPUP = """
<h1>Rustle Stage 2 Popup</h1>
<p id="popup-marker">rustle-stage2-popup-marker</p>
<a id="first" href="/first">First page</a>
"""
PAGES = {
    "/": ("Rustle Stage 2 First", FIRST),
    "/first": ("Rustle Stage 2 First", FIRST),
    "/second": ("Rustle Stage 2 Second", SECOND),
    "/popup": ("Rustle Stage 2 Popup", POPUP),
}
DOWNLOADS = {
    "/download/one/fixture.txt": b"Rustle stage 2 download one.\n",
    "/download/two/fixture.txt": b"Rustle stage 2 download two.\n",
}


class FixtureServer(ThreadingHTTPServer):
    def __init__(self, port):
        super().__init__(("127.0.0.1", port), FixtureHandler)
        self.hits = Counter()
        self.lock = Lock()


class FixtureHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        # Ignore queries; never use path components as names on the filesystem.
        try:
            target = urlsplit(self.path)
        except ValueError:
            self.send_error(HTTPStatus.BAD_REQUEST)
            return
        if target.scheme or target.netloc:
            self.send_error(HTTPStatus.BAD_REQUEST)
            return
        path = target.path
        if path == "/status":
            with self.server.lock:
                body = json.dumps(dict(self.server.hits), sort_keys=True).encode("utf-8")
            self.respond(HTTPStatus.OK, body, "application/json; charset=utf-8")
        elif path in PAGES:
            hit = self.count(path)
            title, page = PAGES[path]
            body = (
                f'<!doctype html><html lang="en"><meta charset="utf-8">'
                f"<title>{title}</title><main>{page}"
                f'<p id="visit" data-count="{hit}">Visit: {hit}</p></main>'
            ).encode("utf-8")
            self.respond(HTTPStatus.OK, body, "text/html; charset=utf-8")
        elif path in ("/empty404", "/empty500"):
            self.respond(HTTPStatus(int(path[-3:])), b"", "text/html")
        elif path == "/redirect":
            self.count(path)
            self.respond(HTTPStatus.FOUND, headers={"Location": "/second"})
        elif path in DOWNLOADS:
            self.count(path)
            self.respond(
                HTTPStatus.OK,
                DOWNLOADS[path],
                "application/octet-stream",
                {"Content-Disposition": 'attachment; filename="fixture.txt"'},
            )
        else:
            self.respond(HTTPStatus.NOT_FOUND, b"Not found\n", "text/plain; charset=utf-8")

    def count(self, path):
        with self.server.lock:
            self.server.hits[path] += 1
            return self.server.hits[path]

    def respond(self, status, body=b"", content_type=None, headers=None):
        self.send_response(status)
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", "default-src 'none'; base-uri 'none'; form-action 'none'")
        self.send_header("Content-Length", str(len(body)))
        if content_type:
            self.send_header("Content-Type", content_type)
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        if body:
            self.wfile.write(body)

    def log_message(self, format, *args):
        # Do not echo arbitrary request URLs from local callers.
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=0, help="127.0.0.1 TCP port; 0 allocates one")
    options = parser.parse_args()
    if not 0 <= options.port <= 65535:
        parser.error("--port must be in 0..65535")
    with FixtureServer(options.port) as server:
        print(f"RUSTLE_STAGE2_FIXTURE=http://127.0.0.1:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
