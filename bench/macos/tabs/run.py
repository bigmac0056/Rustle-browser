"""One blank, ten blanks, nine loaded pages, aged backgrounds, one survivor."""

import http.server
import json
import pathlib
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time


class Site(http.server.BaseHTTPRequestHandler):
    def handle(self):
        try:
            super().handle()
        except ConnectionResetError:
            # Closing a WebView may tear down an idle preconnected socket.
            pass

    def log_message(self, *args):
        pass

    def do_GET(self):
        n = int(self.path[1:]) if self.path[1:].isdigit() else 0
        body = f"""<!doctype html><title>Fixture</title><input id=d><script>
        let n={n};
        window.buf=new Uint8Array((n===1?256:16)*1024*1024);
        for(let i=0;i<buf.length;i+=4096)buf[i]=i/4096%251+1;
        if(n===2)d.value='draft';
        window.ok=!!buf.length;
        </script>"""
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body.encode())


def run(name):
    if not name.isalnum():
        raise SystemExit("Use an alphanumeric build name")
    root = (
        pathlib.Path(__file__).resolve().parents[3] / ".stage1-local/experiment" / name
    )
    results_dir = root
    temp = subprocess.check_output(
        ["getconf", "DARWIN_USER_TEMP_DIR"], text=True
    ).strip()
    root = pathlib.Path(tempfile.mkdtemp(prefix="rustle-tabs-", dir=temp)).resolve()
    shutil.copytree(results_dir / "Tabs.app", root / "Tabs.app")
    profile = pathlib.Path(tempfile.mkdtemp(prefix="qa-release-", dir=root))
    binary = root / "Tabs.app/Contents/MacOS/Rustle"
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    print(name, profile, flush=True)
    seq = 0

    def op(code, **data):
        nonlocal seq
        msg = profile / "tmp"
        msg.write_text(json.dumps(dict(op=code, **data)))
        msg.rename(profile / f"in{seq}")
        out = profile / f"out{seq}"
        seq += 1
        if code == "end":
            return
        for i in range(600):
            if out.exists() and out.stat().st_size:
                try:
                    return json.loads(out.read_text())
                except json.JSONDecodeError:
                    pass  # Native write is still in progress.
            time.sleep(0.025)
        raise TimeoutError(code)

    results = {}

    def sample(label):
        rows = []
        since = time.monotonic() - start if label.startswith("close") else None
        state = op("state")
        assert not state["focused"], state
        for _ in range(3):
            probe = subprocess.run(
                [results_dir / "probe", str(state["pid"]), "rustle", binary],
                capture_output=True,
                check=True,
            )
            item = json.loads(probe.stdout)
            assert item["complete"], item
            rows.append(item)
            time.sleep(0.16)
        mb = (
            statistics.median(r["total_physical_footprint_bytes"] for r in rows)
            / 1048576
        )
        print(
            name,
            label,
            round(mb, 2),
            state["tabs"],
            state["live"],
            len(item["processes"]),
            state["snaps"],
            flush=True,
        )
        results[label] = {"elapsed": since, "mib": mb, "state": state, "samples": rows}
        (results_dir / (profile.name + ".json")).write_text(
            json.dumps(results, indent=2)
        )

    subprocess.run(
        [
            "open",
            "-gnj",
            "--stderr",
            root / "app.log",
            root / "Tabs.app",
            "--args",
            "--release-smoke",
            profile,
        ],
        check=True,
    )
    for _ in range(240):
        if (profile / "browser.sqlite3").is_file():
            break
        time.sleep(0.05)
    else:
        raise RuntimeError("QA store failed to open")
    start = None
    try:
        op("state")
        time.sleep(2)
        sample("start")
        for _ in range(9):
            op("new")
        time.sleep(1)
        sample("blanks")
        op("close")
        for i in range(1, 10):
            if i > 1:
                op("new")
            op("go", url=f"http://127.0.0.1:{server.server_port}/{i}")
            for j in range(24):
                doc = op("check")
                if doc == [
                    "complete",
                    True,
                    "hidden",
                    (256 if i == 1 else 16) * 1048576,
                    "/" + str(i),
                ]:
                    break
            else:
                raise RuntimeError(doc)
        time.sleep(2)
        sample("load")
        results["burst"] = op("burst")
        sample("events")
        op("age")
        time.sleep(6)
        sample("idle")
        op("close")
        start = time.monotonic()
        for delta in (10, 30, 60):
            time.sleep(max(0, start + delta - time.monotonic() - 0.12))
            sample(f"close{delta}")
    finally:
        op("end")
        server.shutdown()
        server.server_close()
        time.sleep(0.8)
    # Only the synthetic disposable app and its QA state. Raw samples stay in results_dir.
    shutil.rmtree(root)


if __name__ == "__main__":
    for name in sys.argv[1:]:
        run(name)
