"""Where the time went, and how good the fast checks are, from the task logs.

    python3 check_times.py [folder] [--since 2026-12-23_150000]
"""

import argparse
import re
from collections import Counter, defaultdict
from pathlib import Path
from statistics import median

LINE = re.compile(r"^\s*([\d.]+)s  (\w+)\s+(.*)")
TOOK = re.compile(r"\(([\d.]+)s\)$")
GRADE = re.compile(r'^(?P<line>.*) by (?P<by>\w+): (?P<rest>.*)$')
SAID = re.compile(r"\b(windows|ocr|ai) (yes|no|unsure) ([\d.]+)s")


def read(path):
    for raw in path.read_text(encoding="utf-8").splitlines():
        if m := LINE.match(raw):
            yield float(m[1]), m[2], m[3].rstrip()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("folder", nargs="?", default=str(Path.home() / "code_bao/SkyAgent/logs"))
    ap.add_argument("--since", default="")
    a = ap.parse_args()
    groups = defaultdict(lambda: dict(n=0, time=Counter(), by=defaultdict(list), wrong=[], graded=0, late=0))
    for path in sorted(Path(a.folder).glob("*.log")):
        if path.name < a.since:
            continue
        events = [e for e in read(path)]
        setup = next((x for _, k, x in events if k == "SETUP"), "before this version")
        g, cur, safety = groups[setup], 0.0, None
        g["n"] += 1
        for t, kind, x in events:
            if kind == "GRADE":
                if m := GRADE.match(x):
                    said = {w: (v, float(s)) for w, v, s in SAID.findall(m["rest"])}
                    if m["by"] in said:
                        g["by"][m["by"]].append(said[m["by"]][1])
                    if m["by"] in ("windows", "ocr") and "ai" in said:
                        if said["ai"][0] == "unsure":
                            g["late"] += 1
                        else:
                            g["graded"] += 1
                        if said["ai"][0] == "no":
                            g["wrong"].append(f"{path.name[:17]} at {t:.0f}s {x}")
                continue
            if kind == "CHECK" and x.startswith("safety:"):
                safety = t
            elif kind == "CHECK" and x.endswith(("seen in the window", "says Windows")):
                g["old"] = g.get("old", 0) + 1
            if kind == "STEP":
                m = TOOK.search(x)
                start = t - (float(m[1]) if m else 0.0)
                if start > cur:
                    g["time"]["thinking"] += start - cur
                    cur = start
                if safety is not None and safety > cur and not x.startswith("expect"):
                    g["time"]["safety"] += safety - cur
                    cur = safety
                part, safety = "checking" if x.startswith("expect") else "doing", None
            elif kind == "PLAN":
                part = "thinking"
            elif kind in ("LOOK", "END"):
                part = "new picture"
            else:
                continue
            if t > cur:
                g["time"][part] += t - cur
                cur = t
    for setup, g in groups.items():
        total = sum(g["time"].values()) or 1
        print(f"\n== {setup}: {g['n']} tasks, {total / g['n']:.1f} s each")
        for part, s in g["time"].most_common():
            print(f"   {part:12s}{s / g['n']:6.1f} s  {100 * s / total:3.0f}%")
        known = {k: v for k, v in g["by"].items() if v}
        for by, v in known.items():
            print(f"   check by {by:8s}{len(v):4d}  typical {median(v):.2f} s, longest {max(v):.1f} s")
        if known:
            fast = sum(len(v) for k, v in known.items() if k != "ai")
            print(f"   answered fast instead of by the AI: {fast} of {sum(map(len, known.values()))}")
            print(f"   already answered by Windows before this version: {g.get('old', 0)}")
            print(f"   fast yes the AI graded: {g['graded']} ({g['late']} more unsure), disagreed: {len(g['wrong'])}")
            for w in g["wrong"]:
                print("     " + w)


if __name__ == "__main__":
    main()
