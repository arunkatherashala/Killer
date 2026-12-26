"""List pinch attempts in a debug log: every stretch where the thumb-index ratio dips low, and whether it became a click.

    python tools/pinch_attempts.py logs/mouse2.jsonl [attempt_below]

Shows the ratio trace of each attempt so the press/release thresholds can be set from what hands really do.
"""

import json
import sys
from pathlib import Path

below = float(sys.argv[2]) if len(sys.argv) > 2 else 0.50
frames = [json.loads(line) for line in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if '"event"' not in line]
t0 = frames[0]["t"]

attempts, current = [], []
for i, f in enumerate(frames):
    ri = f["dbg"].get("ri") if f["hand"] and f["mode"] == "mouse" else None
    if ri is not None and ri < below:
        current.append(i)
    elif current:
        attempts.append(current)
        current = []
if current:
    attempts.append(current)

ok = 0
for run in attempts:
    if len(run) < 2:
        continue
    pressed = any(a[0] == "down" for i in run for a in frames[i].get("acts", []))
    ok += pressed
    ratios = [frames[i]["dbg"]["ri"] for i in run]
    fingers = sorted({frames[i]["dbg"].get("fingers", "?") for i in run})
    rm_closer = sum(1 for i in run if frames[i]["dbg"].get("rm", 9) < frames[i]["dbg"].get("ri", 9))
    print(f"{(frames[run[0]]['t'] - t0) / 1000:6.1f}s  {len(run):3} frames  min {min(ratios):.2f}  "
          f"{'CLICK' if pressed else 'miss '}  fingers {','.join(fingers[:3])}  middle-tip-nearer-in {rm_closer}")
    print("        " + " ".join(f"{r:.2f}" for r in ratios[:24]))
print(f"\n{ok} of {sum(1 for r in attempts if len(r) >= 2)} attempts became a click (threshold: press below 0.30)")
