#!/usr/bin/env python3
"""Draws the race in the README from what compare.py measured.

    python3 tools/render-compare/race.py --input DIR --output docs/assets/render-race.gif

Each picture appears when the program that made it would have finished, going by the
middle times from starting the program to a picture file. Needs numpy, Pillow, and ffmpeg.
"""

import argparse
import json
import subprocess
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

from compare import load, screen

TILE, GAP, SIDE, TOP = 196, 8, 24, 112
PANEL = 3 * TILE + 2 * GAP
WIDTH, HEIGHT = 2 * PANEL + 3 * SIDE, TOP + 2 * TILE + GAP + 58
GROUND, EMPTY, INK, DIM, ACCENT = "#12151b", "#1b2029", "#e8ebf0", "#a3adbb", "#f2b632"
SPEED, RATE, HOLD = 2, 10, 5
SAMPLES = 64


def font(size, bold=False):
    found = subprocess.run(["fc-match", "-f", "%{file}", f"Inter,sans-serif:weight={200 if bold else 80}"],
                           capture_output=True, text=True, check=True).stdout
    return ImageFont.truetype(found, size)


def tile(path, size):
    """The picture on a light ground, with the same colors for both renderers."""
    light = load(path, size)
    ground = np.linspace(0.86, 0.66, size)[:, None, None]
    shown = screen(light[..., :3] + (1 - light[..., 3:4]) * ground)
    return Image.fromarray((shown * 255 + 0.5).astype(np.uint8)).resize((TILE, TILE), Image.LANCZOS)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    result = json.loads((args.input / "result.json").read_text())
    models, size = result["models"], result["size"]
    sides = []
    for who, title in (("ours", "Create3D"), ("blender", f"Cycles, Blender {models[0]['blender'].split()[0]}")):
        ends = np.cumsum([m["from_start"][who] for m in models])
        tiles = [tile(args.input / m["model"] / f"{who}-{SAMPLES}-denoised.bin", size) for m in models]
        sides.append((title, ends, tiles))
    large, middle, small = font(30, True), font(30), font(17)
    last = max(ends[-1] for _, ends, _ in sides)

    def draw(now):
        frame = Image.new("RGB", (WIDTH, HEIGHT), GROUND)
        pen = ImageDraw.Draw(frame)
        for side, (title, ends, tiles) in enumerate(sides):
            left = SIDE + side * (PANEL + SIDE)
            done = now >= ends[-1]
            pen.text((left, 28), title, INK, large)
            pen.text((left + PANEL, 28), f"{min(now, ends[-1]):.1f} s", ACCENT if done else INK, middle, anchor="ra")
            pen.text((left, 72), f"{int((ends <= now).sum())} of {len(ends)} pictures", DIM, small)
            for i, (end, picture) in enumerate(zip(ends, tiles)):
                x, y = left + i % 3 * (TILE + GAP), TOP + i // 3 * (TILE + GAP)
                if end <= now:
                    frame.paste(picture, (x, y))
                    continue
                pen.rectangle((x, y, x + TILE - 1, y + TILE - 1), EMPTY)
                start = ends[i - 1] if i else 0
                if start <= now:
                    share = (now - start) / (end - start)
                    pen.rectangle((x, y + TILE - 4, x + max(1, int(TILE * share)) - 1, y + TILE - 1), DIM)
        pen.text((SIDE, HEIGHT - 38), f"Measured from starting the program to a saved {size} x {size} picture, {SAMPLES} light paths "
                 f"per pixel, denoised. Same {result['threads']} CPU cores, no GPU. Shown at {SPEED}x speed.", DIM, small)
        return frame

    count = int(last / SPEED * RATE) + 2
    command = ["ffmpeg", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{WIDTH}x{HEIGHT}", "-r", str(RATE), "-i", "-",
               "-vf", "split[a][b];[a]palettegen=max_colors=200:stats_mode=full[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle",
               str(args.output)]
    video = subprocess.Popen(command, stdin=subprocess.PIPE)
    for i in range(count + HOLD * RATE):
        video.stdin.write(draw(min(last, i / RATE * SPEED)).tobytes())
    video.stdin.close()
    if video.wait():
        raise SystemExit("ffmpeg failed")
    print(args.output, args.output.stat().st_size, [round(float(e[-1]), 1) for _, e, _ in sides])


if __name__ == "__main__":
    main()
