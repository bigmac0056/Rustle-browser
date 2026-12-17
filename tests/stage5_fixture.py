#!/usr/bin/env python3
"""Rustle Stage 5 privacy fixture: only static, isolated loopback routes."""

import argparse
from collections import Counter
from html import escape
from http import HTTPStatus
from http.cookies import CookieError, SimpleCookie
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from threading import Lock
from urllib.parse import urlsplit

HOSTS = {"127.0.0.1", "localhost"}
COOKIE_NAME = "rustle_stage5_cookie"
STORAGE_NAME = "rustle-stage5-storage"
NORMAL = "normal-fixture"
PRIVATE = "private-fixture"
ROUTES = {
    "/": ("normal", "Rustle Stage 5 Normal", None),
    "/normal": ("normal", "Rustle Stage 5 Normal", None),
    "/normal/second": ("normal", "Rustle Stage 5 Normal Second", None),
    "/normal/write": ("normal", "Rustle Stage 5 Normal Write", NORMAL),
    "/normal/read": ("normal", "Rustle Stage 5 Normal Read", None),
    "/private": ("private", "Rustle Stage 5 Private", None),
    "/private/write": ("private", "Rustle Stage 5 Private Write", PRIVATE),
    "/private/read": ("private", "Rustle Stage 5 Private Read", None),
    "/private/popup": ("private", "Rustle Stage 5 Private Popup", None),
}
CSP = (
    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; "
    "base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
)
JS = """
(() => {
    const sanitize = value => value === null ? null :
        value === 'normal-fixture' || value === 'private-fixture' ? value : 'other';
    const cookieName = 'rustle_stage5_cookie=';
    const storageKey = 'rustle-stage5-storage';
    const write = FIXTURE_WRITE;
    let storageAvailable = true;
    if (write !== null) {
        try { localStorage.setItem(storageKey, write); }
        catch { storageAvailable = false; }
    }
    window.rustleStage5Observation = () => {
        let storageValue = null;
        let cookieValue = null;
        let cookieAvailable = true;
        try { storageValue = sanitize(localStorage.getItem(storageKey)); }
        catch { storageAvailable = false; }
        try {
            const pair = document.cookie.split(';').map(s => s.trim())
                .find(s => s.startsWith(cookieName));
            cookieValue = sanitize(pair ? pair.slice(cookieName.length) : null);
        } catch { cookieAvailable = false; }
        return {
            href: location.href,
            title: document.title,
            generation: FIXTURE_GENERATION,
            scope: FIXTURE_SCOPE,
            storageAvailable,
            storageValue,
            cookieAvailable,
            cookieValue,
            serverCookie: FIXTURE_SERVER_COOKIE,
            ready: true
        };
    };
    document.getElementById('observation').textContent =
        JSON.stringify(window.rustleStage5Observation());
})();
"""


def page(path, host, port, generation, stored_cookie):
    scope, title, write = ROUTES[path]
    alt = "localhost" if host == "127.0.0.1" else "127.0.0.1"
    other = f"http://{alt}:{port}{path}"
    route_links = (
        '<a id="popup" href="/private/popup" target="_blank" rel="noopener">Open privacy popup</a> '
        if scope == "private"
        else '<a id="second" href="/normal/second">Visit normal second page</a> '
    )
    script = (JS.replace("FIXTURE_WRITE", json.dumps(write))
                .replace("FIXTURE_GENERATION", str(generation))
                .replace("FIXTURE_SCOPE", json.dumps(scope))
                .replace("FIXTURE_SERVER_COOKIE", json.dumps(stored_cookie)))
    return f"""<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>{escape(title)}</title>
<style>
body {{ font: 17px system-ui; margin: 22px; }}
pre {{ white-space: pre-wrap; overflow-wrap: anywhere; }}
a {{ margin-right: 12px; }}
</style></head>
<body><main>
<h1>{escape(title)}</h1>
<p id="marker">Rustle Stage 5 {scope} fixture marker</p>
<p id="generation" data-generation="{generation}">Generation: {generation}</p>
<nav>{route_links}
<a id="read" href="/{scope}/read">Read test storage</a>
<a id="write" href="/{scope}/write">Set test storage</a>
<a id="other-host" href="{other}">Open same path on other loopback host</a></nav>
<pre id="observation" role="status">Reading fixture storage…</pre>
</main><script>{script}</script></body></html>
""".encode("utf-8")


def read_cookie(header):
    # Do not copy any non-fixture header values into responses or diagnostics.
    if not header:
        return None
    if len(header) > 4096:
        return "other"
    try:
        jar = SimpleCookie(header)
    except CookieError:
        return "other"
    if COOKIE_NAME not in jar:
        return None
    value = jar[COOKIE_NAME].value
    return value if value in (NORMAL, PRIVATE) else "other"


class FixtureServer(ThreadingHTTPServer):
    def __init__(self, port):
        super().__init__(("127.0.0.1", port), FixtureHandler)
        self.lock = Lock()
        self.by_host = {host: Counter() for host in HOSTS}
        self.cookie_by_host = {host: {} for host in HOSTS}
        self.total_pages = 0


class FixtureHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        port = self.server.server_port
        headers = self.headers.get_all("Host") or []
        if len(headers) != 1:
            self.respond(400, b"Loopback host required\n")
            return
        variants = {f"{name}:{port}": name for name in HOSTS}
        if port == 80:
            variants.update({name: name for name in HOSTS})
        host = variants.get(headers[0].lower())
        try:
            target = urlsplit(self.path)
        except ValueError:
            target = None
        if not host or target is None or target.scheme or target.netloc or target.query or target.fragment:
            self.respond(400, b"Invalid fixture request\n")
            return
        if target.path == "/status":
            with self.server.lock:
                body = json.dumps({
                    "by_host": self.server.by_host,
                    "cookie_classes_by_host": self.server.cookie_by_host,
                    "total_pages": self.server.total_pages,
                }, sort_keys=True).encode("utf-8")
            self.respond(200, body, "application/json; charset=utf-8")
            return
        path = target.path
        if path not in ROUTES:
            self.respond(404, b"No fixture route\n")
            return
        cookie = read_cookie(self.headers.get("Cookie"))
        with self.server.lock:
            self.server.total_pages += 1
            generation = self.server.total_pages
            self.server.by_host[host][path] += 1
            counts = self.server.cookie_by_host[host].setdefault(path, Counter())
            counts[cookie or "absent"] += 1
        write = ROUTES[path][2]
        response_cookie = (
            f"{COOKIE_NAME}={write}; Path=/; Max-Age=86400; SameSite=Strict" if write else None
        )
        self.respond(
            200, page(path, host, port, generation, cookie),
            "text/html; charset=utf-8", response_cookie,
        )

    def respond(self, code, body, mime="text/plain; charset=utf-8", cookie=None):
        self.send_response(code)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", CSP)
        self.send_header("Referrer-Policy", "no-referrer")
        if cookie:
            self.send_header("Set-Cookie", cookie)
        self.end_headers()
        self.wfile.write(body)

    def send_error(self, code, message=None, explain=None):
        status = HTTPStatus(code)
        self.respond(status, b"Invalid fixture request\n")

    def log_message(self, format, *args):
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=0, help="IPv4 loopback port; 0 allocates one")
    options = parser.parse_args()
    if not 0 <= options.port <= 65535:
        parser.error("--port must be in 0..65535")
    with FixtureServer(options.port) as server:
        print(f"RUSTLE_STAGE5_FIXTURE=http://127.0.0.1:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
