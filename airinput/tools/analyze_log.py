"""Summarise an airmouse debug log (AIRMOUSE_LOG): frame rate, latency, jitter, clicks and typing.

    python tools/analyze_log.py airmouse.jsonl

Prints numbers, then a list of things that look wrong, so a live session can be turned into tuning decisions.
"""

from __future__ import annotations

import json
import statistics
import sys
from dataclasses import dataclass, field
from pathlib import Path


def pct(values: list[float], q: float) -> float:
    if not values:
        return float("nan")
    s = sorted(values)
    return s[min(len(s) - 1, int(round(q * (len(s) - 1))))]


def describe(name: str, values: list[float], unit: str = "ms") -> str:
    if not values:
        return f"{name}: no data"
    return (f"{name}: median {statistics.median(values):.1f}{unit}  p95 {pct(values, 0.95):.1f}{unit}  "
            f"max {max(values):.1f}{unit}")


def noise(points: list[tuple[float, float]]) -> float:
    """Frame-to-frame jitter: median magnitude of the second difference, which a steady move cancels out."""
    if len(points) < 3:
        return float("nan")
    d = [abs(points[i][0] - 2 * points[i - 1][0] + points[i - 2][0])
         + abs(points[i][1] - 2 * points[i - 1][1] + points[i - 2][1])
         for i in range(2, len(points))]
    return statistics.median(d)


@dataclass
class Report:
    lines: list[str] = field(default_factory=list)
    problems: list[str] = field(default_factory=list)

    def add(self, text: str = "") -> None:
        self.lines.append(text)

    def problem(self, text: str) -> None:
        self.problems.append(text)


def load(path: Path) -> tuple[list[dict], list[dict]]:
    frames, events = [], []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        rec = json.loads(line)
        (events if "event" in rec else frames).append(rec)
    return frames, events


def actions_of(frames: list[dict], kind: str) -> list[tuple[int, list]]:
    return [(i, a) for i, f in enumerate(frames) for a in f.get("acts", []) if a[0] == kind]


def analyze(frames: list[dict], events: list[dict]) -> Report:
    r = Report()
    if len(frames) < 3:
        r.add(f"only {len(frames)} frames logged")
        r.problem("not enough data")
        return r

    # --- timing ---------------------------------------------------------------------------------------------
    ts = [f["t"] for f in frames]
    dts = [b - a for a, b in zip(ts, ts[1:])]
    seconds = (ts[-1] - ts[0]) / 1000
    fps = len(frames) / seconds if seconds > 0 else 0
    r.add(f"frames: {len(frames)} over {seconds:.1f} s  =  {fps:.1f} fps")
    r.add(describe("frame interval", dts))
    r.add(describe("capture -> Killer (lag)", [f["lag"] for f in frames]))
    r.add(describe("tracker time (lat)", [f.get("lat", 0) for f in frames]))
    r.add(describe("camera wait (rd)", [f.get("rd", 0) for f in frames]))
    r.add(describe("Killer processing (proc)", [f["proc"] for f in frames]))
    gaps = sum(1 for d in dts if d > 100)
    r.add(f"gaps > 100 ms: {gaps}; stale packets dropped: {sum(1 for e in events if e['event'] == 'stale')}")
    if fps < 20:
        r.problem(f"only {fps:.0f} fps: the pointer updates in visible steps (camera or tracker too slow)")
    if pct([f["lag"] + f["proc"] for f in frames], 0.95) > 120:
        r.problem("p95 end-to-end lag is over 120 ms: the cursor will feel behind the hand")
    if gaps > len(frames) * 0.02:
        r.problem(f"{gaps} gaps over 100 ms: frames are being dropped or the camera stalls")

    with_hand = [f for f in frames if f["hand"]]
    r.add(f"hand visible: {100 * len(with_hand) / len(frames):.0f}% of frames")

    # --- pointer jitter and lag (mouse mode, pointing) ------------------------------------------------------
    pointing = [f for f in with_hand
                if f["mode"] == "mouse" and "raw" in f["dbg"] and f["ptr"]
                and f["dbg"]["fingers"][1] == "I" and f["dbg"].get("ri", 9) > 0.45]
    if len(pointing) > 10:
        raw = [tuple(f["dbg"]["raw"]) for f in pointing]
        out = [tuple(f["ptr"]) for f in pointing]
        nr, nf = noise(raw), noise(out)
        removed = 100 * (1 - nf / nr) if nr else 0
        r.add(f"pointer noise (2nd difference, px): raw {nr:.1f}  filtered {nf:.1f}  -> the filter removes {removed:.0f}%")
        err = [abs(a[0] - b[0]) + abs(a[1] - b[1]) for a, b in zip(raw, out)]
        r.add(describe("filter lag (|raw - filtered|)", err, "px"))
        still = []
        for i in range(0, len(raw) - 10, 10):
            w = raw[i:i + 10]
            if max(p[0] for p in w) - min(p[0] for p in w) < 40 and max(p[1] for p in w) - min(p[1] for p in w) < 40:
                o = out[i:i + 10]
                still.append((statistics.pstdev([p[0] for p in o]) + statistics.pstdev([p[1] for p in o]),
                              statistics.pstdev([p[0] for p in w]) + statistics.pstdev([p[1] for p in w])))
        if still:
            wobble_out = statistics.mean(s[0] for s in still)
            r.add(f"still hand ({len(still)} windows): wobble raw {statistics.mean(s[1] for s in still):.1f}px, "
                  f"filtered {wobble_out:.1f}px")
            if wobble_out > 6:
                r.problem("the pointer still wobbles more than 6 px while the hand is held still")
        if nf > 12:
            r.problem(f"filtered pointer noise is {nf:.0f} px per frame: visibly jittery")
        if statistics.median(err) > 60:
            r.problem("the filter lags the raw pointer by over 60 px: the cursor will feel sluggish")

    # --- pinch ----------------------------------------------------------------------------------------------
    ratios_free = [f["dbg"]["ri"] for f in with_hand
                   if f["dbg"].get("fingers", "-----")[1] == "I" and "ri" in f["dbg"] and not f.get("acts")]
    if ratios_free:
        r.add("thumb-index ratio while pointing: "
              + "  ".join(f"p{int(q * 100)} {pct(ratios_free, q):.2f}" for q in (0.05, 0.25, 0.5, 0.75, 0.95))
              + "   (pinch down < 0.30, up > 0.42)")
    downs = [i for i, _ in actions_of(frames, "down")]
    ups = [i for i, _ in actions_of(frames, "up")]
    r.add(f"left presses: {len(downs)}, releases: {len(ups)}, right clicks: {len(actions_of(frames, 'click'))}, "
          f"scroll notches: {len(actions_of(frames, 'scroll'))}")
    blips = []
    for d in downs:
        later = [u for u in ups if u > d]
        if later and frames[later[0]]["t"] - frames[d]["t"] < 120:
            blips.append(d)
    if blips:
        r.problem(f"{len(blips)} presses lasted under 120 ms: pinch flicker (ratio hovering near the threshold)")
    for d in downs[:8]:
        before = [frames[j]["dbg"].get("ri") for j in range(max(0, d - 4), d + 1)]
        r.add("  press ratios (4 frames before -> press): " + " ".join("-" if v is None else f"{v:.2f}" for v in before))

    # --- mode and keyboard ----------------------------------------------------------------------------------
    toggles = [a[1] for _, a in actions_of(frames, "mode")]
    r.add(f"mode switches: {toggles}")
    keys = [(i, a[1]) for i, a in actions_of(frames, "key")]
    if keys:
        r.add("keys typed: " + "".join(k if len(k) == 1 else f"<{k}>" for _, k in keys))
    kb = [f for f in with_hand if f["mode"] == "keyboard" and f["ptr"]]
    if kb:
        hovers = [f["hover"] for f in kb]
        changes = sum(1 for a, b in zip(hovers, hovers[1:]) if a != b)
        rate = changes / max(1, len(kb))
        r.add(f"keyboard: {len(kb)} frames, hover changed {changes} times ({rate * 100:.0f}% of frames), "
              f"no key under the pointer {100 * sum(1 for h in hovers if h < 0) / len(hovers):.0f}% of the time")
        if keys:
            flips = sum(1 for i, _ in keys if len({frames[j]["hover"] for j in range(max(0, i - 4), i + 1)}) > 1)
            r.add(f"key presses where the hovered key changed in the 4 frames before: {flips}/{len(keys)}")
            if flips > len(keys) * 0.3:
                r.problem(f"{flips}/{len(keys)} key presses happened while the pointer was moving between keys")
        if rate > 0.15:
            r.problem("the hovered key flips constantly: pointer jitter is larger than the keys")
    return r


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    frames, events = load(Path(sys.argv[1]))
    report = analyze(frames, events)
    print("\n".join(report.lines))
    print()
    if report.problems:
        print("PROBLEMS")
        for p in report.problems:
            print(" -", p)
    else:
        print("no problems detected")
    return 0


if __name__ == "__main__":
    sys.exit(main())
