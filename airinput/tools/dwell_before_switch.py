"""How long the pointer sat on one key before each Mouse-key dwell switch.

    python tools/dwell_before_switch.py logs/kb3.jsonl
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
    for i, r in enumerate(rows):
        if i and r["mode"] == "mouse" and rows[i - 1]["mode"] == "keyboard":
            j = i - 1
            key = rows[j]["hover"]
            while j > 0 and rows[j - 1]["mode"] == "keyboard" and rows[j - 1]["hover"] == key:
                j -= 1
            print(f"left the keyboard at {rows[i]['t']}: on key {key} for {(rows[i - 1]['t'] - rows[j]['t']) / 1000:.2f} s")


if __name__ == "__main__":
    main(sys.argv[1])
