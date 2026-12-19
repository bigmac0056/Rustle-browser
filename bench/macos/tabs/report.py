"""Check the extended experiments and emit one row per sampling point."""

import csv
import json
import sys
from pathlib import Path
from statistics import median

from analyze import MIB, renderers


def validate(data, suite):
    pid = data["start"]["state"]["pid"]
    for name, point in data.items():
        if not isinstance(point, dict) or "samples" not in point:
            continue
        rows = point["samples"]
        assert len(rows) == 3
        assert point["state"]["pid"] == pid and not point["state"]["focused"]
        assert all(s["root_pid"] == pid and s["complete"] for s in rows)
        assert (
            point["mib"]
            == median(s["total_physical_footprint_bytes"] for s in rows) / MIB
        )
        if name.startswith("close"):
            assert abs(point["elapsed"] - int(name[5:])) < 1
            assert point["state"]["tabs"] == 1
    if suite == "cycles":
        for delta in (10, 30, 60):
            assert all(len(renderers(s)) == 2 for s in data[f"close{delta}"]["samples"])
    if suite == "cycles":
        survivor = set(renderers(data["before"]["samples"][0]))
        assert len(survivor) == 2
        heavy = set()
        for i in range(1, 11):
            node = data[f"loaded{i}"]
            for row in node["samples"]:
                seen = renderers(row)
                assert len(seen) == 6 and survivor < set(seen)
                assert max(seen.values()) > 240
                heavy.add(max(seen, key=seen.get))
            for row in data[f"after{i}" if i < 10 else "close10"]["samples"]:
                assert set(renderers(row)) == survivor
        assert len(heavy) == 10
        for delta in (10, 30, 60):
            for row in data[f"close{delta}"]["samples"]:
                assert set(renderers(row)) == survivor and not heavy.intersection(
                    renderers(row)
                )
    if suite == "public":
        assert len(data["pages"]) == data["loaded"]["state"]["tabs"] == 30
        assert len(data["restore"]) == 3
        for i, doc in data["pages"].items():
            if not doc or not all(doc[k] for k in ("ready", "secure", "title", "body")):
                print(f"Content unconfirmed, pid {pid}, tab {i}", file=sys.stderr)
        for delta in (10, 30, 60):
            point = data[f"close{delta}"]
            counts = [len(renderers(s)) for s in point["samples"]]
            if counts != [2, 2, 2]:
                print(
                    f"WebContent retention at +{delta}s, pid {pid}: {counts}",
                    file=sys.stderr,
                )
    if suite == "latency":
        assert len(data["pages"]) == data["loaded"]["state"]["tabs"] == 9
        assert len(data["restore"]) == 3
        for item in data["restore"]:
            for doc in (data["pages"][str(item["id"])], item["doc"]):
                assert all(doc[k] for k in ("ready", "secure", "title", "body"))
            assert item["cold"] == (item["gen"] > 1)
    if suite == "media":
        assert data["initial2"]["draft"] and data["initial3"]["scroll"] > 0
        for i in (2, 3, 4, 5, 10, 11, 13):
            assert f"return{i}" in data
        checks = {
            "draft": data["return2"]["doc"]["draft"],
            "scroll": data["initial3"]["scroll"] == data["return3"]["doc"]["scroll"],
            "PiP": data["initial4"]["pip"] and data["return4"]["doc"]["pip"],
            "video": data["initial4"]["playing"] and data["return4"]["doc"]["playing"],
            "audio": data["initial5"]["playing"] and data["return5"]["doc"]["playing"],
        }
        for i in (10, 11, 13, 14):
            if f"return{i}" in data:
                status = data[f"return{i}"]["check"]
                checks[f"fixture {i}"] = status and status[:2] == ["complete", True]
        for name, ok in checks.items():
            if not ok:
                print(
                    f"Check failed or unavailable, pid {pid}: {name}", file=sys.stderr
                )
    if suite == "split":
        for key in ("loaded", "idle", "left", "right", "bottom", "top"):
            state = data[key]["state"]
            pair = state["pair"]
            assert pair and not pair["suspended"]
            assert (
                int(pair["leftId"]) == data["ids"][-1]
                and int(pair["rightId"]) == data["ids"][0]
            )
            assert {data["ids"][-1], data["ids"][0]}.issubset(state["live"])
            left, right = pair["left"], pair["right"]
            assert left["width"] > 0 and right["width"] > 0
            assert left["x"] + left["width"] <= right["x"]
    if suite == "blank":
        assert data["blanks"]["state"]["tabs"] == 10
        assert len(data["layouts"]) == 4 and "web" in data
        assert all(
            x and x["width"] > 0 and x["inside"] and x["tiles"] == 5 and x["clock"] > 0
            for x in data["layouts"].values()
        )
        assert (
            data["typed"]["draft"]
            and not data["next"]["draft"]
            and data["back"]["draft"]
        )


if __name__ == "__main__":
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(
        [
            "variant",
            "suite",
            "phase",
            "mib",
            "mtl_mib",
            "webcontent",
            "live",
            "snaps",
            "stable_renderers",
        ]
    )
    for path in map(Path, sys.argv[1:]):
        data = json.loads(path.read_text())
        suite = path.name.split("-")[0]
        validate(data, suite)
        for name, node in data.items():
            if not isinstance(node, dict) or "samples" not in node:
                continue
            state = node["state"]
            rows = node["samples"]
            mtl = (
                median(
                    sum(
                        p["physical_footprint_bytes"]
                        for p in r["processes"]
                        if p["name"] == "MTLCompilerService"
                    )
                    for r in rows
                )
                / MIB
            )
            writer.writerow(
                [
                    path.parent.name,
                    suite,
                    name,
                    round(node["mib"], 2),
                    round(mtl, 2),
                    len(renderers(rows[1])),
                    len(state["live"]),
                    state["snaps"],
                    len({frozenset(renderers(r)) for r in rows}) == 1,
                ]
            )
