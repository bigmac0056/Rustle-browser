"""Serve a single synthetic page, never a directory or a user's data."""
import os
import subprocess
import sys
from http.server import HTTPServer, BaseHTTPRequestHandler
from pathlib import Path
from threading import Thread


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != '/':
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Security-Policy', "default-src 'none'; style-src 'unsafe-inline'")
        self.end_headers()
        self.wfile.write(b'<!doctype html><title>Disposable extension test</title><form><input autocomplete="username"><input type="password" autocomplete="current-password"></form>')


with HTTPServer(('127.0.0.1',0),Page) as server:
    Thread(target=server.serve_forever,daemon=True).start()
    exe = Path(os.getenv('CARGO_TARGET_DIR','target'))/'debug/examples/webkit_lab'
    subprocess.run([exe,sys.argv[1],str(server.server_port)],check=True,timeout=25)
