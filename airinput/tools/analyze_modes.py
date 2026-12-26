"""Mode switches in a debug log: what the pointer and the actions were around each one.

    python tools/analyze_modes.py logs/kb3.jsonl
"""
import json
import sys


def main(path):
    rows = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line:
                try:
                    r = json.loads(line)
                except ValueError:
                    continue
                if "t" in r and "mode" in r:
                    rows.append(r)
    if not rows:
        print("empty log")
        return
    t0 = rows[0]["t"]
    print(f"{len(rows)} frames, {(rows[-1]['t'] - t0) / 1000:.1f} s")
    last = rows[0]["mode"]
    for i, r in enumerate(rows):
        if r["mode"] != last:
            print(f"\nswitch {last} -> {r['mode']} at {(r['t'] - t0) / 1000:.2f} s (frame {i})")
            for q in rows[max(0, i - 6): i + 8]:
                print(
                    f"  {(q['t'] - t0) / 1000:7.2f}s mode={q['mode']:8s} hand={int(bool(q['hand']))} "
                    f"ptr={q['ptr']} hover={q['hover']} acts={q['acts']}"
                )
            last = r["mode"]
    kb = [r for r in rows if r["mode"] == "keyboard"]
    print(f"\nframes in keyboard mode: {len(kb)}")
    typed = [a for r in rows for a in r["acts"] if a]
    print("actions:", typed[:40])


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "logs/kb3.jsonl")
