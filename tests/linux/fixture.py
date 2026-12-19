#!/usr/bin/env python3
"""Serve a closed, local manual fixture. No directory serving, logs or autoplay."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
from threading import Lock

PAGE = """<!doctype html><html lang="ru"><meta charset="utf-8">
<title>Rustle · Проверка Omarchy</title><main><h1>Проверка Rustle</h1>
<p>Введите и скопируйте: Привет, Rustle! Найдите слово фиолетовый.</p>
<label>Первое поле <input id="a" autofocus></label> <label>Второе поле <input id="b"></label>
<p><a href="/second">Вторая страница</a> · <a href="/fixture.txt" download>Скачать fixture.txt</a></p>
<p>Память сайта: <output id="state">…</output> <button id="store">Записать тестовую метку</button></p>
<video src="/silent.webm" controls muted preload="metadata" width="256"></video>
<p>VP8, 128×72, две секунды, аудиодорожки нет; нажмите ▶ вручную. Запустите PiP, если доступен.</p>
<script src="/qa.js"></script></main></html>""".encode()
SECOND = """<!doctype html><html lang="ru"><meta charset="utf-8"><title>Rustle · Вторая страница</title>
<h1>Вторая страница</h1><a href="/">Назад к проверке</a><script src="/qa.js"></script></html>""".encode()
JS = """'use strict';
const key = 'rustle_fixture_synthetic';
function read() {
  document.querySelector('#state').textContent =
    'cookie ' + (document.cookie.split('; ').includes(key + '=yes') ? '+' : '-') +
    ', localStorage ' + (localStorage.getItem(key) === 'yes' ? '+' : '-');
}
const report = label => fetch('/proof/' + label, {method:'POST',body:''}).catch(() => {});
document.addEventListener('keydown', e => {
  if (!e.isTrusted || e.key !== 'F8') return;
  const field = document.querySelector('#a');
  if (field && document.activeElement !== field) field.focus();
  if (!field || document.activeElement === field) report(location.pathname === '/second' ? 'second' : 'first');
});
const text = 'Привет, Rustle!';
document.querySelector('#a')?.addEventListener('input', e => {
  if (!e.isTrusted) return;
  const value = e.target.value;
  if (value.length === 1) report(value === text[0] ? 'initial' : 'unexpected');
  if (value === 'Привет') report('russian');
  if (value === text) report('typed');
});
let clipboardMatched = false;
document.querySelector('#b')?.addEventListener('paste', e => {
  clipboardMatched = e.isTrusted && e.clipboardData.getData('text/plain') === text;
});
document.querySelector('#b')?.addEventListener('input', e => {
  if(clipboardMatched && e.isTrusted && e.target.value === text) report('pasted');
});
if (document.querySelector('#store')) { document.querySelector('#store').onclick = () => {
  document.cookie = key + '=yes; Path=/; SameSite=Strict'; localStorage.setItem(key, 'yes'); read();
};
read(); }""".encode()
VIDEO = Path(__file__).with_name('silent-vp8.webm').read_bytes()
PAGES = {'/': ('text/html; charset=utf-8', PAGE), '/second': ('text/html; charset=utf-8', SECOND),
         '/qa.js': ('application/javascript; charset=utf-8', JS), '/fixture.txt': ('text/plain', b'Rustle synthetic download\n'),
         '/silent.webm': ('video/webm', VIDEO)}


class Fixture(ThreadingHTTPServer):
    def __init__(self, media=None):
        super().__init__(('127.0.0.1', 0), Handler)
        self.events = dict.fromkeys(('first', 'second', 'initial', 'unexpected', 'russian', 'typed', 'pasted'), 0)
        self.page_gets = dict.fromkeys(('/', '/second'), 0)
        self.pages = PAGES.copy()
        if media:
            self.pages['/qa.mp4'] = ('video/mp4', media)
            self.pages['/qa.js'] = ('application/javascript; charset=utf-8',
                                    JS + b'\n' + Path(__file__).with_name('playback.js').read_bytes())
            self.events.update(dict.fromkeys(('mse', 'avc', 'pcm', 'mediaError'), 0))
        self.lock = Lock()


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        origin = f'http://127.0.0.1:{self.server.server_port}'
        key = self.path.removeprefix('/proof/')
        if (self.headers.get('Host') != origin[7:] or self.headers.get('Origin') != origin
                or self.headers.get('Content-Length') != '0' or self.headers.get('Transfer-Encoding')
                or not self.path.startswith('/proof/') or key not in self.server.events):
            self.send_error(400)
            return
        with self.server.lock:
            self.server.events[key] += 1
        self.send_response(204)
        self.end_headers()

    def do_GET(self):
        if self.headers.get('Host') != f'127.0.0.1:{self.server.server_port}':
            self.send_error(400)
            return
        if self.path == '/status':
            with self.server.lock:
                body = json.dumps(self.server.events).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Cache-Control', 'no-store')
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path not in self.server.pages:
            self.send_error(404)
            return
        kind, data = self.server.pages[self.path]
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(data)))
        self.send_header('Cache-Control', 'no-store')
        self.send_header('X-Content-Type-Options', 'nosniff')
        self.send_header('Content-Security-Policy', "default-src 'none'; script-src 'self'; connect-src 'self'; media-src 'self' blob:; base-uri 'none'; form-action 'none'")
        if self.path == '/fixture.txt':
            self.send_header('Content-Disposition', 'attachment; filename="fixture.txt"')
        self.end_headers()
        try:
            self.wfile.write(data)
        except (ConnectionResetError, BrokenPipeError):
            return
        if self.path in self.server.page_gets:
            with self.server.lock:
                self.server.page_gets[self.path] += 1

    def log_message(self, *_):
        pass


if __name__ == '__main__':
    with Fixture() as server:
        print(f'http://127.0.0.1:{server.server_port}/', flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
