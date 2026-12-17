#!/usr/bin/env python3
"""Serve fixed Stage 3 pages over IPv4 loopback; no filesystem or external requests."""

import argparse
import base64
from collections import Counter
from html import escape
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import struct
from threading import Lock
from urllib.parse import urlsplit
import zlib

PAGE_PREFIX = "Rustle Stage 3 "
HOMES = ("127.0.0.1", "localhost")
DATA_ICON = "/first"
NET_ICON = "/second"
SPA_ROUTES = ("/spa", "/spa/pushed")
TITLES = {
    "/": "First",
    "/first": "First",
    "/second": "Second",
    "/long": "Long",
    "/spa": "SPA",
    "/spa/pushed": "SPA Pushed",
    "/popup": "Popup",
}
SPA_JS = """
(() => {
  const title = () => {
    const part = location.hash === '#stage3-hash' ? 'SPA Hash'
      : location.pathname === '/spa/pushed' ? 'SPA Pushed'
      : 'SPA';
    document.title = 'Rustle Stage 3 ' + part;
    document.querySelector('#spa-state').textContent = part;
  };
  document.querySelector('#push').onclick = () => {
    history.pushState(null, '', '/spa/pushed');
    title();
  };
  document.querySelector('#hash').onclick = () => {
    location.hash = 'stage3-hash';
    title();
  };
  window.addEventListener('popstate', title);
  window.addEventListener('hashchange', title);
  title();
})();
"""


def png(color):
    """Create a solid 16 px RGBA icon using only stdlib."""
    width = 16
    height = 16

    def chunk(kind, data):
        return struct.pack("!I", len(data)) + kind + data + struct.pack(
            "!I", zlib.crc32(kind + data) & 0xffffffff
        )

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack("!2I5B", width, height, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress((b"\0" + bytes(color) * width) * height))
        + chunk(b"IEND", b"")
    )


GREEN = png((42, 162, 70, 255))
BLUE = png((40, 108, 209, 255))
GREEN_URI = "data:image/png;base64," + base64.b64encode(GREEN).decode("ascii")


def page(path, host, port, generation, visits):
    title = PAGE_PREFIX + TITLES[path]
    icon = ""
    if path in ("/", DATA_ICON):
        icon = f'<link rel="icon" type="image/png" href="{GREEN_URI}">'
    elif path == NET_ICON:
        icon = '<link rel="icon" type="image/png" href="/favicon.png">'
    alternate = HOMES[1] if host == HOMES[0] else HOMES[0]
    spa = (
        "<p><button id=push type=button>Push state</button> "
        "<button id=hash type=button>Set hash</button> "
        '<span id="spa-state"></span></p><script>' + SPA_JS + "</script>"
        if path in SPA_ROUTES
        else ""
    )
    long = (
        '<div class="spacer" aria-hidden="true"></div>'
        '<p id="bottom" tabindex="-1">Stage 3 bottom marker</p>'
        '<label>Bottom editor <input id="bottom-editor" autocomplete="off"></label>'
        if path == "/long"
        else ""
    )
    return f"""<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>{escape(title)}</title>{icon}
<style>
body {{ font: 17px system-ui; margin: 20px; }}
nav a {{ display: inline-block; margin-right: 12px; }}
.spacer {{ height: 3600px; background: linear-gradient(#fff, #e2ebf3); }}
</style></head>
<body><main>
<h1>{escape(title)}</h1>
<p id="generation" data-generation="{generation}">Generation: {generation}</p>
<p id="visit" data-count="{visits}">Visit: {visits}</p>
<p id="host">Host: {escape(host)}</p>
<label>Stage 3 edit field <input id="focus" type="text" autocomplete="off"></label>
<nav>
<a id="first" href="/first">First</a>
<a id="second" href="/second">Second</a>
<a id="long" href="/long">Long</a>
<a id="spa" href="/spa">SPA</a>
<a id="popup" href="/popup" target="_blank" rel="noopener">Open new tab</a>
<a id="other-host" href="http://{alternate}:{port}{path}">Same path on other host</a>
</nav>
{spa}{long}
</main></body></html>
""".encode("utf-8")


class FixtureServer(ThreadingHTTPServer):
    def __init__(self, port):
        super().__init__(("127.0.0.1", port), FixtureHandler)
        self.by_host = {host: Counter() for host in HOMES}
        self.total_pages = 0
        self.lock = Lock()


class FixtureHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        try:
            host = urlsplit("//" + self.headers.get("Host", "")).hostname
            target = urlsplit(self.path)
        except ValueError:
            self.response(HTTPStatus.BAD_REQUEST, b"Invalid test request\n")
            return
        if host not in HOMES or target.scheme or target.netloc:
            self.response(HTTPStatus.BAD_REQUEST, b"Loopback host required\n")
            return
        path = target.path
        if path == "/status":
            with self.server.lock:
                body = json.dumps(
                    {"by_host": self.server.by_host, "total_pages": self.server.total_pages},
                    sort_keys=True,
                ).encode("utf-8")
            self.response(HTTPStatus.OK, body, "application/json; charset=utf-8")
        elif path == "/favicon.png":
            self.response(HTTPStatus.OK, BLUE, "image/png")
        elif path in TITLES:
            with self.server.lock:
                self.server.by_host[host][path] += 1
                self.server.total_pages += 1
                visits = self.server.by_host[host][path]
                generation = self.server.total_pages
            self.response(
                HTTPStatus.OK,
                page(path, host, self.server.server_port, generation, visits),
                "text/html; charset=utf-8",
            )
        else:
            self.response(HTTPStatus.NOT_FOUND, b"Not found\n")

    def response(self, status, body, mime="text/plain; charset=utf-8"):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header(
            "Content-Security-Policy",
            "default-src 'none'; img-src 'self' data:; script-src 'unsafe-inline'; "
            "style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; "
            "connect-src 'self'; frame-ancestors 'none'",
        )
        self.end_headers()
        if body:
            self.wfile.write(body)

    def log_message(self, format, *args):
        # Never echo arbitrary URLs or request headers.
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=0, help="IPv4 loopback port; 0 allocates one")
    args = parser.parse_args()
    if not 0 <= args.port <= 65535:
        parser.error("--port must be in 0..65535")
    with FixtureServer(args.port) as server:
        print(f"RUSTLE_STAGE3_FIXTURE=http://127.0.0.1:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
