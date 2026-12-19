from http.server import HTTPServer, SimpleHTTPRequestHandler
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
from threading import Thread
import os
os.chdir(Path(__file__).resolve().parent)
with TemporaryDirectory() as tmp, HTTPServer(('127.0.0.1',0),SimpleHTTPRequestHandler) as server:
    exe = Path(tmp)/'probe'
    run(['clang','-fobjc-arc','-framework','Cocoa','-framework','WebKit','probe.m','-o',exe],check=True)
    Thread(target=server.serve_forever,daemon=True).start()
    run([exe,str(server.server_port)],timeout=15,check=True)
