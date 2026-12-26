"""Stand-in for the camera tracker: sends scripted synthetic hands to the Killer air mouse over UDP.

    python tests/fake_tracker.py point 0.5 0.465 [seconds]     # a pointing hand held at (x, y)
    python tests/fake_tracker.py none [seconds]                # no hand in view

Used by tests/e2e_check.ps1; never clicks unless asked to (`pinch`).
"""

import json
import socket
import sys
import time


def hand(tip_x: float, tip_y: float, pinch: bool = False) -> list[list[float]]:
    """21 landmarks of a hand with only the index finger extended, its tip at (tip_x, tip_y)."""
    lm = [[0.5, 0.8, 0.0] for _ in range(21)]
    lm[1], lm[2] = [0.44, 0.75, 0.0], [0.40, 0.70, 0.0]
    lm[3], lm[4] = [0.44, 0.67, 0.0], [0.47, 0.62, 0.0]
    mcp_x, mcp_y = [0.45, 0.50, 0.55, 0.60], [0.55, 0.52, 0.55, 0.60]
    for f in range(4):
        base, x, y = 5 + f * 4, mcp_x[f], mcp_y[f]
        lm[base] = [x, y, 0.0]
        if f == 0:  # index extended
            lm[base + 1], lm[base + 2], lm[base + 3] = [x, y - 0.08, 0.0], [x, y - 0.14, 0.0], [x, y - 0.20, 0.0]
        else:  # folded
            lm[base + 1], lm[base + 2], lm[base + 3] = [x, y - 0.06, 0.0], [x, y - 0.02, 0.0], [x, y + 0.04, 0.0]
    if pinch:
        lm[4] = [lm[8][0] + 0.01, lm[8][1] + 0.01, 0.0]
    dx, dy = tip_x - lm[8][0], tip_y - lm[8][1]
    return [[x + dx, y + dy, z] for x, y, z in lm]


def main() -> None:
    mode = sys.argv[1]
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    if mode == "pinch":
        # point at (x, y) for a second, then hold a pinch for the given seconds, then stop sending altogether
        x, y, hold = float(sys.argv[2]), float(sys.argv[3]), float(sys.argv[4])
        send_for(sock, [{"score": 0.99, "handed": 0.5, "lm": hand(x, y)}], 1.0)
        send_for(sock, [{"score": 0.99, "handed": 0.5, "lm": hand(x, y, pinch=True)}], hold)
        return
    if mode == "point":
        x, y, seconds = float(sys.argv[2]), float(sys.argv[3]), float(sys.argv[4]) if len(sys.argv) > 4 else 2.0
        hands = [{"score": 0.99, "handed": 0.5, "lm": hand(x, y)}]
    else:
        seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 2.0
        hands = []
    send_for(sock, hands, seconds)


def send_for(sock: socket.socket, hands: list, seconds: float) -> None:
    end = time.time() + seconds
    while time.time() < end:
        packet = {"v": 1, "t": int(time.time() * 1000), "w": 640, "h": 480, "hands": hands}
        sock.sendto((json.dumps(packet) + "\n").encode(), ("127.0.0.1", 47000))
        time.sleep(1 / 30)


if __name__ == "__main__":
    main()
