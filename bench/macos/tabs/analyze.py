"""Validate complete replay files and print an anonymized CSV, one row per run."""

import csv
import json
import sys
from pathlib import Path
from statistics import median

MIB = 1024**2
PHASES = ("start", "blanks", "load", "events", "idle", "close10", "close30", "close60")


def renderers(sample):
    return {
        (proc["pid"], proc["birth"]): proc["physical_footprint_bytes"] / MIB
        for proc in sample["processes"]
        if proc["name"].endswith(".WebContent")
    }


def summary(data):
    values = []
    root = data["start"]["state"]["pid"]
    for phase in PHASES:
        node = data[phase]
        state = node["state"]
        assert state["pid"] == root and not state["focused"]
        assert (state["width"], state["height"]) == (1840, 1160)
        rows = node["samples"]
        assert len(rows) == 3 and all(
            s["complete"] and s["root_pid"] == root for s in rows
        )
        assert len({frozenset(renderers(s)) for s in rows}) == 1
        values.append(
            round(median(s["total_physical_footprint_bytes"] for s in rows) / MIB, 2)
        )
    assert len(data["load"]["state"]["live"]) == 9
    assert data["blanks"]["state"]["tabs"] == 10
    loaded = renderers(data["load"]["samples"][1])
    assert len(loaded) == 10
    heavy = max(loaded, key=loaded.get)
    assert loaded[heavy] > 240
    idle = renderers(data["idle"]["samples"][1])
    live = data["idle"]["state"]["live"]
    assert 11 in live and 18 in live
    for seconds in (10, 30, 60):
        node = data[f"close{seconds}"]
        assert node["state"]["tabs"] == 1 and node["state"]["live"] == [18]
        if node.get("elapsed") is not None:
            assert abs(node["elapsed"] - seconds) < 1
        for row in node["samples"]:
            remaining = renderers(row)
            assert len(remaining) == 2 and heavy not in remaining
            assert set(remaining) < set(loaded)
    snaps = data["events"]["state"]["snaps"] - data["load"]["state"]["snaps"]
    mtl = any(
        p["name"] == "MTLCompilerService"
        for p in data["load"]["samples"][1]["processes"]
    )
    return [
        *values,
        len(live),
        round(loaded[heavy], 2),
        heavy in idle,
        snaps,
        data["burst"]["us"],
        mtl,
    ]


if __name__ == "__main__":
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(
        [
            "variant",
            "repeat",
            *PHASES,
            "live_idle",
            "heavy_mib",
            "heavy_idle",
            "updates",
            "enqueue_us",
            "metal_compiler",
        ]
    )
    for folder in sys.argv[1:]:
        directory = Path(folder)
        count = 0
        for source in sorted(
            directory.glob("qa-release-*.json"), key=lambda p: p.stat().st_mtime
        ):
            data = json.loads(source.read_text())
            if "close60" not in data:
                print("Incomplete run excluded:", source.name, file=sys.stderr)
                continue
            count += 1
            out.writerow([directory.name, count, *summary(data)])
        if not count:
            raise SystemExit(f"No complete run for {directory.name}")
