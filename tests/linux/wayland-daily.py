#!/usr/bin/env python3
"""Drive an unmodified installed release in a private headless Sway, never the desktop."""
import contextlib
import json
import os
from pathlib import Path
import struct
import signal
import select
import socket
import subprocess as sp
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
from fixture import Fixture


def until(check, label, timeout=18):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(.15)
    raise RuntimeError('timeout: ' + label)


def exercise(executable):
    if not sys.platform.startswith('linux') or os.getuid() == 0:
        raise ValueError('requires unprivileged Linux')
    if os.environ.get('WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS', '0') not in ('', '0'):
        raise ValueError('refusing a disabled sandbox')
    binary = str(Path(executable).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix='rustle-wayland-') as t, contextlib.ExitStack() as jobs:
        base = Path(t)
        env = dict(os.environ)
        for name in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK', 'I3SOCK', 'DBUS_SESSION_BUS_ADDRESS'):
            env.pop(name, None)
        for name in ('HOME', 'XDG_RUNTIME_DIR', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME', 'XDG_CACHE_HOME'):
            env[name] = str(base / name)
            Path(env[name]).mkdir(mode=0o700)
        env.update(GDK_BACKEND='wayland', XDG_CURRENT_DESKTOP='sway', XDG_SESSION_TYPE='wayland',
                   WLR_BACKENDS='headless', WLR_RENDERER='pixman', WLR_LIBINPUT_NO_DEVICES='1')
        cwd = base / 'empty'
        cwd.mkdir()
        runtime = Path(env['XDG_RUNTIME_DIR'])
        bus = base / 'qa-dbus'
        def proc(*args, ready=None):
            child = sp.Popen(args, cwd=cwd, env=env, stdin=sp.DEVNULL,
                             stdout=sp.PIPE if ready is not None else sp.DEVNULL,
                             stderr=sp.DEVNULL, start_new_session=True)
            if ready is not None:
                def observe():
                    # Drain stdout without recording page data or forwarding logs.
                    with child.stdout as stream:
                        for line in stream:
                            if line.strip() == b'Rustle: shell ready':
                                ready.set()
                threading.Thread(target=observe, daemon=True).start()
            def finish():
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGTERM)
                    try:
                        child.wait(5)
                    except sp.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL)
                        child.wait()
            jobs.callback(finish)
            return child
        # Only children of this one test share these sockets.
        proc('dbus-daemon', '--session', '--nofork', '--nopidfile', '--address=unix:path=' + str(bus))
        until(bus.is_socket, 'session bus')
        env['DBUS_SESSION_BUS_ADDRESS'] = 'unix:path=' + str(bus)
        media = None
        if os.environ.get('RUSTLE_QA_AV') == '1':
            # A private audio server, with no hardware modules or desktop sink.
            proc('pulseaudio', '-n', '--daemonize=no', '--exit-idle-time=-1',
                 '-L', 'module-native-protocol-unix', '-L', 'module-null-sink')
            until(lambda: (runtime / 'pulse/native').is_socket(), 'private test audio server')
            media = sp.check_output([
                'ffmpeg', '-v', 'error', '-f', 'lavfi', '-i', 'color=red:s=160x90:r=24',
                '-f', 'lavfi', '-i', 'sine=frequency=440:sample_rate=48000', '-t', '4',
                '-c:v', 'libx264', '-profile:v', 'baseline', '-level', '3.0', '-g', '24',
                '-c:a', 'aac', '-movflags', '+empty_moov+frag_keyframe+default_base_moof',
                '-f', 'mp4', 'pipe:1'], env=env, timeout=20)
        config = base / 'sway-qa.conf'
        config.write_text('xwayland disable\noutput * resolution 1280x800\n')
        compositor = proc('sway', '-c', str(config))
        until(lambda: any(runtime.glob(f'sway-ipc.*.{compositor.pid}.sock')), 'private compositor IPC')
        env['SWAYSOCK'] = str(next(runtime.glob(f'sway-ipc.*.{compositor.pid}.sock')))
        until(lambda: any(p.is_socket() for p in runtime.glob('wayland-*')), 'private Wayland')
        env['WAYLAND_DISPLAY'] = next(p.name for p in runtime.glob('wayland-*') if p.is_socket())
        def run(*args, output=False):
            return sp.run(args, env=env, cwd=cwd, check=True, timeout=6, stdin=sp.DEVNULL,
                          stdout=sp.PIPE if output else sp.DEVNULL, stderr=sp.DEVNULL).stdout
        # Use a single US/Russian XKB map and physical evdev key codes. Do
        # not replace the keymap in the middle of an accelerator or a paste.
        src = Path(__file__).resolve().parent
        for mode, target in [('client-header', 'virtual-keyboard.h'), ('private-code', 'protocol.c')]:
            run('wayland-scanner', mode, str(src / 'virtual-keyboard-unstable-v1.xml'), str(base / target))
        run('cc', '-I', str(base), str(src / 'fixture-keyboard.c'), str(base / 'protocol.c'),
            '-lwayland-client', '-lxkbcommon', '-o', str(base / 'keyboard'))
        with socket.socket(socket.AF_UNIX) as sock:
            sock.connect(str(runtime / env['WAYLAND_DISPLAY']))
            fd = sock.fileno()
            keyboard = jobs.enter_context(sp.Popen(
                [str(base / 'keyboard')], cwd=cwd, env=dict(env, WAYLAND_SOCKET=str(fd)),
                pass_fds=(fd,), stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.DEVNULL))
            jobs.callback(keyboard.kill)
        def ack(expected):
            if not select.select([keyboard.stdout], [], [], 5)[0] or keyboard.stdout.readline().strip() != expected:
                raise RuntimeError('headless keyboard protocol failed')
        ack(b'ready')
        def has_keyboard():
            if keyboard.poll() is not None:
                raise RuntimeError('headless keyboard disconnected')
            seats = json.loads(run('swaymsg', '-r', '-t', 'get_seats', output=True))
            return any(seat['capabilities'] & 2 for seat in seats)
        until(has_keyboard, 'Wayland seat keyboard capability')
        def windows(n):
            yield n
            for child in n.get('nodes', []) + n.get('floating_nodes', []):
                yield from windows(child)
        def focused(app):
            return any(n.get('pid') == app.pid and n.get('shell') == 'xdg_shell' and n.get('focused')
                       for n in windows(json.loads(run('swaymsg', '-r', '-t', 'get_tree', output=True))))
        codes = {'Tab': 15, 'Return': 28, 'F8': 66, 'F9': 67, ' ': 57, '/': 53, '.': 52, ',': 51,
                 ':': 39, '!': 2, **dict(zip('1234567890', range(2, 12))),
                 **dict(zip('qwertyuiop', range(16, 26))), **dict(zip('asdfghjkl', range(30, 39))),
                 **dict(zip('zxcvbnm', range(44, 51)))}
        russian = dict(zip('привет', 'yijkmb'))
        def key(k, ctrl=False, shift=False):
            char = k.lower() if len(k) == 1 else k
            code = codes[russian.get(char, char)]
            mods = (4 if ctrl else 0) | int(shift or k != char or k in (':', '!'))
            keyboard.stdin.write(f'{code} {mods}\n'.encode())
            keyboard.stdin.flush()
            ack(b'ok')
            time.sleep(.08 if ctrl or len(k) > 1 else .015)
        def type_text(value):
            for char in value:
                key(char)
        def ctrl(k, shift=False):
            key(k, ctrl=True, shift=shift)
        with Fixture(media) as server:
            th = threading.Thread(target=server.serve_forever, daemon=True)
            th.start()
            jobs.callback(server.shutdown)
            origin = f'http://127.0.0.1:{server.server_port}/'
            def count(label):
                with server.lock:
                    return server.events[label]
            def page(label, step):
                before = count(label)
                def hit():
                    key('F8')
                    time.sleep(.2)
                    return count(label) > before
                until(hit, f'{step}: focused {label}')
                print(f'PASS Sway {step}: focused {label}', flush=True)
            def go(url):
                ctrl('l')
                # Allow GTK to dispatch the accelerator and focus the Shell.
                time.sleep(.9)
                type_text(url)
                key('Return')
            def navigate_cold():
                # The compositor may still be applying initial keyboard focus.
                # Retry only the first synthetic navigation, and only until
                # the fixture sees the real document GET. F8 remains a
                # separate DOM/focus proof below.
                def receipt():
                    with server.lock:
                        return server.page_gets['/']
                before = receipt()
                for _ in range(5):
                    if receipt() > before:
                        return
                    go(origin)
                    deadline = time.monotonic() + 3
                    while time.monotonic() < deadline:
                        if receipt() > before:
                            return
                        time.sleep(.1)
                raise RuntimeError('cold Ctrl+L navigation produced no loopback document GET')
            def open_app():
                ready = threading.Event()
                app = proc(binary, ready=ready)
                def started():
                    if app.poll() is not None:
                        raise RuntimeError('browser exited before Shell initialization')
                    return ready.is_set()
                until(started, 'Shell ready', timeout=60)
                until(lambda: focused(app), 'own focused native xdg_shell window')
                return app
            def screenshot(app):
                # Private compositor only; fetch and export the exact focused Rustle rect.
                destination = os.environ.get('RUSTLE_QA_SCREENSHOT')
                if not destination:
                    return
                dest = Path(destination)
                if not dest.is_absolute() or not dest.parent.is_dir() or dest.suffix != '.png':
                    raise ValueError('invalid synthetic screenshot destination')
                tree = json.loads(run('swaymsg', '-r', '-t', 'get_tree', output=True))
                matches = [n['rect'] for n in windows(tree) if n.get('pid') == app.pid and
                           n.get('shell') == 'xdg_shell' and n.get('focused')]
                if len(matches) != 1:
                    raise ValueError('cannot isolate own window')
                r = matches[0]
                geometry = '{x},{y} {width}x{height}'.format(**r)
                data = run('grim', '-g', geometry, '-t', 'png', '-', output=True)
                if (data[:8] != bytes.fromhex('89504e470d0a1a0a') or len(data) < 4096 or
                        struct.unpack('>2I', data[16:24]) != (r['width'], r['height'])):
                    raise ValueError('unexpected screenshot')
                with dest.open('xb') as out:
                    out.write(data)
            def close_app(app):
                ctrl('q')
                if app.wait(timeout=12):
                    raise RuntimeError('ungraceful app quit')
            app = open_app()
            navigate_cold()
            print('PASS Sway Ctrl+L and document GET', flush=True)
            page('first', 'initial navigation')
            type_text('Привет')
            until(lambda: count('initial') or count('unexpected'), 'first trusted text input')
            until(lambda: count('russian'), 'exact Cyrillic word')
            type_text(', Rustle!')
            until(lambda: count('typed'), 'trusted Cyrillic entry')
            ctrl('a')
            ctrl('c')
            key('Tab')
            ctrl('v')
            until(lambda: count('pasted'), 'native copy/paste and DOM contents')
            print('PASS exact Cyrillic, mixed text and clipboard', flush=True)
            screenshot(app)
            if media:
                key('F9')
                try:
                    until(lambda: count('avc') and count('pcm') and count('mse'), 'MSE playback')
                finally:
                    for item in ('mse', 'avc', 'pcm', 'mediaError'):
                        print(f'Wayland playback {item}={count(item)}', flush=True)
                if count('mediaError'):
                    raise RuntimeError('media playback error')
                print('PASS installed MSE: H.264 pixels and AAC audio samples', flush=True)
            ctrl('t')
            time.sleep(.5)
            go(origin + 'second')
            page('second', 'new tab navigation')
            ctrl('Tab')
            page('first', 'previous tab')
            ctrl('Tab')
            page('second', 'next tab')
            ctrl('w')
            page('first', 'close tab')
            ctrl('t', shift=True)
            page('second', 'reopen tab')
            close_app(app)
            if not (Path(env['XDG_DATA_HOME']) / 'Rustle' / 'browser.sqlite3').is_file():
                raise RuntimeError('normal quit did not leave SQLite in the isolated XDG profile')
            app = open_app()
            page('second', 'restore active tab')
            ctrl('Tab')
            page('first', 'restore background tab')
            close_app(app)
            server.shutdown()
            th.join()
        print('PASS installed release: own native Wayland window, local HTTP, Cyrillic, clipboard, Ctrl+L/T/Tab/W/Shift+T/Q, two tabs after normal restart')


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit('Usage: wayland-daily.py /absolute/path/to/release/rustle')
    try:
        exercise(sys.argv[1])
    except (OSError, RuntimeError, ValueError, sp.SubprocessError) as e:
        # Do not include raw window data, environment or command arguments.
        msg = str(e) if isinstance(e, (RuntimeError, ValueError)) else type(e).__name__
        sys.exit('FAIL isolated release everyday scenario: ' + msg)
