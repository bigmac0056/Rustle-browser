"""Opt-in stress runs. Only public and latency use the network outside loopback."""

import time


def run(suite, op, sample, data, port):
    def fixture(i):
        return op("fixture", url=f"http://127.0.0.1:{port}/{i}")["active"]

    def ready(i):
        for _ in range(32):
            r = op("check")
            if r and r[0:2] == ["complete", True] and r[-1] == "/" + str(i):
                return
        raise RuntimeError(r)

    if suite == "cycles":
        survivor = fixture(9)
        ready(9)
        op("close")
        time.sleep(2)
        sample("before")
        for cycle in range(1, 11):
            for i in (1, 4, 5, 6):
                fixture(i)
                ready(i)
            op("select", id=survivor)
            ready(9)
            sample(f"loaded{cycle}")
            op("close")
            if cycle < 10:
                time.sleep(2)
                sample(f"after{cycle}")
        return
    if suite in ("public", "latency"):
        # The first three Go references were cold in the guarded 30-page run.
        pages = range(30) if suite == "public" else range(18, 27)
        ids = [op("public", index=pages[0])["active"]]
        op("close")
        ids.extend(op("public", index=i)["active"] for i in pages[1:])
        assert len(set(ids)) == len(pages)
        for _ in range(20):
            if not op("state")["busy"]:
                break
            time.sleep(0.5)
        data["pages"] = {}
        for i in ids:
            op("select", id=i)
            data["pages"][i] = op("inspect")
        sample("loaded")
        if suite == "public":
            data["burst"] = op("burst")
            sample("events")
        op("age")
        time.sleep(13 if suite == "public" else 6)
        state = sample("idle")
        data["restore"] = []
        for i in ids[:3]:
            t = time.monotonic()
            sel = op("select", id=i)
            # A JS callback queued on a provisional document can be discarded
            # when WebKit swaps processes. Keep all waiting inside the timer.
            current = sel
            for _ in range(60):
                if i not in current["busy"]:
                    break
                current = op("state")
            else:
                raise TimeoutError("navigation did not settle")
            for _ in range(30):
                doc = op("inspect")
                if doc and doc["secure"] and doc["ready"] and doc["body"]:
                    break
            data["restore"].append(
                {
                    "id": i,
                    "cold": i not in state["live"],
                    "ms": round((time.monotonic() - t) * 1000),
                    "doc": doc,
                    "gen": sel["gen"],
                }
            )
        sample("restored")
        op("close")
        return
    if suite == "media":
        ids = {}
        for i in (2, 3, 4, 5, 10, 11, 13, 6, 7, 8, 9):
            ids[i] = fixture(i)
            if i == 2:
                op("close")
            ready(12 if i == 11 else i)
            if i < 6:
                op("prepare")
                time.sleep(0.7)
                if i == 4:
                    op("prepare")
                data[f"initial{i}"] = op("inspect")
        data["ids"] = ids
        time.sleep(2)
        sample("loaded")
        data["burst"] = op("burst")
        sample("events")
        op("age")
        time.sleep(9)
        state = sample("idle")
        for i in (2, 3, 4, 5):
            t = time.monotonic()
            sel = op("select", id=ids[i])
            ready(i)
            ms = round(1000 * (time.monotonic() - t))
            time.sleep(0.7)
            data[f"return{i}"] = {
                "cold": ids[i] not in state["live"],
                "ms": ms,
                "gen": sel["gen"],
                "doc": op("inspect"),
            }
        for i in (10, 11, 13):
            sel = op("select", id=ids[i])
            time.sleep(0.6)
            data[f"return{i}"] = {
                "cold": ids[i] not in state["live"],
                "gen": sel["gen"],
                "check": op("check"),
            }
        sample("restored")
        op("close")
        target = fixture(14)
        ready(14)
        op("close")
        for i in range(6, 10):
            fixture(i)
            ready(i)
        op("age")
        time.sleep(4)
        state = sample("sameAddress")
        sel = op("select", id=target)
        time.sleep(0.6)
        data["return14"] = {
            "cold": target not in state["live"],
            "gen": sel["gen"],
            "check": op("check"),
        }
        op("close")
        return
    if suite == "split":
        ids = []
        for i in range(3, 10):
            ids.append(fixture(i))
            ready(i)
            if i == 3:
                op("close")
        op("split", id=ids[0])
        data["ids"] = ids
        sample("loaded")
        op("age")
        time.sleep(7)
        sample("idle")
        for placement in ("left", "right", "bottom", "top"):
            op("place", value=placement)
            sample(placement)
        op("close")
        return
    if suite == "blank":
        initial = op("state")["active"]
        data["first"] = op("blank")
        for _ in range(9):
            op("new")
        time.sleep(2)
        sample("blanks")
        data["layouts"] = {}
        for value in ("left", "right", "bottom", "top"):
            op("place", value=value)
            time.sleep(0.45)
            data["layouts"][value] = op("blank")
        op("select", id=initial)
        data["typed"] = op("type")
        op("new")
        data["next"] = op("blank")
        op("select", id=initial)
        data["back"] = op("blank")
        sample("draft")
        op("close")
        op("go", url=f"http://127.0.0.1:{port}/9")
        ready(9)
        time.sleep(3)
        sample("web")
        return
    raise ValueError(suite)


def media():
    import subprocess

    clips = {}
    for tag, opts in (
        (
            "video",
            ["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-c:v", "libx264"],
        ),
        ("audio", []),
    ):
        clips["/" + tag] = subprocess.check_output(
            [
                "ffmpeg",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=stereo",
                *opts,
                "-t",
                "8",
                "-c:a",
                "aac",
                "-movflags",
                "frag_keyframe+empty_moov",
                "-f",
                "mp4",
                "pipe:1",
            ]
        )
    return clips


def serve(handler):
    import re

    if handler.path in handler.server.clips:
        raw = handler.server.clips[handler.path]
        total = len(raw)
        m = re.fullmatch(r"bytes=(\d+)-(\d*)", handler.headers.get("Range", ""))
        handler.send_response(206 if m else 200)
        if m:
            lo = int(m[1])
            hi = min(int(m[2] or total - 1), total - 1)
            raw = raw[lo : hi + 1]
            handler.send_header("Content-Range", f"bytes {lo}-{hi}/{total}")
        handler.send_header("Content-Type", handler.path[1:] + "/mp4")
        handler.send_header("Accept-Ranges", "bytes")
    elif handler.path in ("/10", "/11", "/12", "/13", "/14"):
        # Cold reload must not masquerade as retention of the original draft.
        path = handler.path
        if path == "/10":
            # No input exists in the light DOM. Only the first GET seeds a draft.
            seed = "false" if getattr(handler.server, "seeded", False) else "true"
            handler.server.seeded = True
            html = f"""<div id=host></div><script>
            const d=document.createElement('input');
            host.attachShadow({{mode:'open'}}).append(d);
            if({seed})d.value='typed';
            Object.defineProperty(window,'ok',{{get:()=>d.value==='typed'}})
            </script>"""
        elif path == "/14":
            if handler.command == "POST":
                html = "<script>window.ok=true</script>"
            elif getattr(handler.server, "posted", False):
                html = "<script>window.ok=false</script>"
            else:
                handler.server.posted = True
                html = '<form action="/14" method="post"></form><script>document.forms[0].submit()</script>'
        elif path == "/11":
            html = '<form action="/12" method="post"></form><script>document.forms[0].submit()</script>'
        elif path == "/12":
            html = (
                "<script>window.ok="
                + str(handler.command == "POST").lower()
                + "</script>"
            )
        else:
            html = '<script>history.pushState({},"","/13#step");window.ok=history.length>1</script>'
        raw = ("<!doctype html><title>Fixture</title>" + html).encode()
        handler.send_response(200)
        handler.send_header("Content-Type", "text/html")
    elif handler.path in ("/2", "/3", "/4", "/5"):
        tag = {"/4": "video", "/5": "audio"}.get(handler.path)
        player = (
            f'<{tag} muted loop playsinline preload="auto" src="/{tag}"></{tag}>'
            if tag
            else ""
        )
        raw = f'<!doctype html><title>Fixture</title><body style="height:12000px"><input id=d>{player}<script>window.ok=true</script>'.encode()
        handler.send_response(200)
        handler.send_header("Content-Type", "text/html")
    else:
        return False
    handler.send_header("Content-Length", str(len(raw)))
    handler.send_header("Cache-Control", "no-store")
    handler.end_headers()
    handler.wfile.write(raw)
    return True
