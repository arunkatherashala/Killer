"""Key presses in a debug log: which key, and how steady the hovered key was just before the pinch.

    python tools/analyze_keys.py logs/kb2.jsonl
"""
import json
import sys


def main(path):
    rows = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            try:
                r = json.loads(line)
            except ValueError:
                continue
            if "t" in r and "mode" in r:
                rows.append(r)
    t0 = rows[0]["t"]
    presses = []
    for i, r in enumerate(rows):
        for a in r["acts"]:
            if a and a[0] == "key":
                presses.append((i, a))
    print(f"{len(rows)} frames, {len(presses)} key presses")
    for i, a in presses:
        t = rows[i]["t"]
        trail = []
        for q in rows[max(0, i - 25): i + 1]:
            h = q["hovers"][0] if q.get("hovers") else q.get("hover", -1)
            trail.append(h)
        distinct = []
        for h in trail:
            if not distinct or distinct[-1] != h:
                distinct.append(h)
        flag = "  <-- unsteady" if len(distinct) > 2 else ""
        print(f"{(t - t0) / 1000:7.2f}s key={a[1]:6s} hover_trail={distinct}{flag}")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "logs/kb2.jsonl")
