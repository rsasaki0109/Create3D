#!/usr/bin/env python3
"""Build the README montage from real create3d-cli output.

Every 3D frame is a recipe built and rendered by the CLI, and the measurements
come from its build reports. Needs Pillow, ffmpeg, and the Inter and JetBrains
Mono fonts.

    cargo build --release -p create3d-cli
    python3 tools/montage/montage.py
"""

import argparse
import copy
import json
import math
import os
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[2]
CLI = ROOT / "target/release/create3d-cli"
WIDTH, HEIGHT, PANEL, FPS = 960, 540, 420, 15
INK, DIM, HOT, DARK = "#e8ebf0", "#7d8794", "#ffb454", "#12151b"


def font(family, size):
    query = subprocess.run(
        ["fc-match", "-f", "%{file}", family], capture_output=True, text=True, check=True
    )
    return ImageFont.truetype(query.stdout, size)


TITLE = font("Inter:bold", 34)
TEXT = font("Inter:medium", 18)
CODE = font("JetBrains Mono:medium", 15)


def recipe(name):
    return json.loads((ROOT / f"samples/recipes/{name}.json").read_text())


def ease(t):
    t = min(max(t, 0.0), 1.0)
    return t * t * (3 - 2 * t)


class Frames:
    """Collects frames first, so that equal models are built only once."""

    def __init__(self, work):
        self.work = work
        self.models = {}
        self.frames = []

    def add(self, model, azimuth, elevation, focus, title, subtitle, code, clip=()):
        key = json.dumps(model)
        index = self.models.setdefault(key, len(self.models))
        self.frames.append((index, azimuth, elevation, focus, title, subtitle, code, clip))

    def run(self, command):
        command = [str(part) for part in command]
        result = subprocess.run(command, capture_output=True, text=True)
        if result.returncode != 0:
            raise SystemExit(f"{' '.join(command)}\n{result.stderr}")
        return result.stdout

    def build(self, item):
        key, index = item
        path = self.work / f"{index}.json"
        path.write_text(key)
        out = self.run([CLI, "build", "--recipe", path, "--output", self.work / f"{index}.c3d"])
        return json.loads(out)

    def draw(self, item):
        number, (index, azimuth, elevation, focus, title, subtitle, code, clip) = item
        shot = self.work / f"shot-{number}.png"
        self.run([
            CLI, "render", "--project", self.work / f"{index}.c3d", "--output", shot,
            "--views", f"orbit:{azimuth:.3f}:{elevation:.3f}", "--size", HEIGHT,
            "--focus", ",".join(f"{v:.5f}" for v in focus), *clip,
        ])
        image = Image.new("RGB", (WIDTH, HEIGHT), DARK)
        image.paste(Image.open(shot), (PANEL, 0))
        shot.unlink()
        pen = ImageDraw.Draw(image)
        pen.text((32, 34), title, INK, TITLE)
        pen.text((32, 84), subtitle, DIM, TEXT)
        for row, line in enumerate(code(self.reports[index])):
            hot = line.startswith("*")
            y = 136 + row * 23
            if hot:
                pen.rectangle((0, y - 3, PANEL - 1, y + 20), "#2a2418")
                pen.rectangle((0, y - 3, 3, y + 20), HOT)
            pen.text((32, y), line.lstrip("*"), HOT if hot else INK, CODE)
        image.save(self.work / f"frame-{number:04}.png")

    def finish(self):
        with ThreadPoolExecutor(os.cpu_count()) as pool:
            reports = pool.map(self.build, self.models.items())
            self.reports = dict(zip(self.models.values(), reports))
            list(pool.map(self.draw, enumerate(self.frames)))


def size_of(report):
    lo = [min(p["min"][i] for p in report["parts"]) for i in range(3)]
    hi = [max(p["max"][i] for p in report["parts"]) for i in range(3)]
    return [h - l for l, h in zip(lo, hi)]


def watertight(report):
    return "yes" if all(p["watertight"] for p in report["parts"]) else "NO"


def assemble(frames):
    drone = recipe("quadcopter")
    steps, each = len(drone["parts"]), 13
    for i in range(steps * each + 8):
        shown = min(i // each + 1, steps)
        model = copy.deepcopy(drone)
        model["parts"] = model["parts"][:shown]
        model["animations"] = []
        code = ['{ "name": "quadcopter",', '  "parts": [']
        for k, part in enumerate(model["parts"]):
            shape = part["shape"]["op"]
            mark = "*" if k == shown - 1 else ""
            code += [f'{mark}    {{ "name": "{part["name"]}",', f'{mark}      "shape": {{ "op": "{shape}", ...']
        code.append("  ] }")
        frames.add(model, 20 + i * 0.75, 26, (0, 0, 0, 0.21), "Describe it",
                   "An agent writes JSON. No Blender.", lambda _, code=code: code)


def stretch(frames):
    drone = recipe("quadcopter")
    count = 54
    for i in range(count):
        # Quantized, so that pauses reuse a build.
        swing = ease(i / 22) - 1.5 * ease((i - 26) / 24)
        arm = round(0.11 + 0.05 * swing, 3)
        model = copy.deepcopy(drone)
        model["parameters"]["arm"] = arm

        def code(report, arm=arm):
            x, y, z = (v * 1000 for v in size_of(report))
            return ['"parameters": {', f'*  "arm": {arm:.3f},', '  "motor_r": 0.014,',
                    '  "prop_r": "=arm * 0.58",', '  "body_w": 0.075, ...', "}", "",
                    "measured after each rebuild:", f"  size  {x:.0f} x {y:.0f} x {z:.0f} mm",
                    f"  watertight  {watertight(report)}"]

        frames.add(model, 84.75 + i * 0.75, 26 + 8 * ease(i / 20), (0, 0, 0, 0.26), "Change one number",
                   "Everything that depends on it follows.", code)


def drill(frames):
    cube = recipe("bored-cube")
    count = 54
    for i in range(count):
        bore = round(0.02 + 0.36 * ease(i / 36), 3)
        model = copy.deepcopy(cube)
        model["parameters"]["bore"] = bore

        def code(report, bore=bore):
            return ['"parameters": {', f'*  "bore": {bore:.3f}', "}", '"op": "difference",', '"children": [',
                    '  { "op": "intersect", ... },', '  { "op": "cylinder",', '    "radius": "=bore", ... },',
                    "  ... two more", "]", "",
                    "measured after each rebuild:", f"  volume  {report['parts'][0]['volume']:.3f} m3",
                    f"  watertight  {watertight(report)}"]

        frames.add(model, 25 + i * 1.0, 28, (0, 0, 0, 0.86), "Cut it",
                   "Booleans that stay solid, sharp edges.", code)


def dress(frames):
    radio = recipe("radio")
    looks = [
        ({"pattern": "wood", "size": 0.16}, 0, 0.35),
        ({"pattern": "weave", "size": 0.03}, 0, 0.25),
        ({"pattern": "brushed", "size": 0.1}, 1, 0.3),
        ({"pattern": "wood", "size": 0.16}, 0, 0.35),
    ]
    each, count = 17, 0
    for texture, metallic, roughness in looks:
        for _ in range(each):
            model = copy.deepcopy(radio)
            model["parts"][0].update(texture=texture, metallic=metallic, roughness=roughness)
            code = ['{ "name": "case",', '  "texture": {', f'*    "pattern": "{texture["pattern"]}",',
                    f'*    "size": {texture["size"]} }},', f'  "metallic": {metallic},',
                    f'  "roughness": {roughness},', '  "shape": { ... } }']
            angle = -38 + 62 * (0.5 - 0.5 * math.cos(math.pi * count / 68))
            count += 1
            frames.add(model, angle, 15, (0.01, 0.092, 0, 0.24), "Dress it",
                       "Textures, metal, gloss, glow.", lambda _, code=code: code)


def light(frames):
    count = 36
    for i in range(count):
        studio = i >= 8
        code = ["render", f'  "look": "{"studio" if studio else "draft"}"']
        look = ()
        if studio:
            code[1] = "*" + code[1]
            code += ["", "soft shadows", "reflections", "light bouncing between parts", "", "traced on the CPU"]
            look = ("--look", "studio", "--samples", "64")
        frames.add(recipe("radio"), -38 + 80 * ease(i / count), 18, (0.01, 0.092, 0, 0.24), "Light it",
                   "Check in drafts. Finish in the studio.", lambda _, code=code: code, look)


def reach(frames):
    arm = recipe("arm")
    duration = arm["animations"][0]["duration"]
    path = ((0, 0, 0.05, 0.255), (0.5, 0, 0.011, 0.255), (1.4, 0.032, 0.011, 0.156), (2.3, -0.052, 0.011, 0.217),
            (3.2, 0.052, 0.011, 0.217), (4.1, -0.032, 0.011, 0.156), (duration, 0, 0, 0))
    count = 60
    for i in range(count):
        time = duration * i / count
        code = ['{ "part": "pen", "reach": {', '    "point": [0, 0.14, 0.18],', '    "aim": { "axis": [0, -1, 0] },',
                '    "keys": [']
        for (start, *at), (end, *_) in zip(path, path[1:]):
            code.append(("*" if start <= time < end else "") + f"      [{start}, {at}],")
        code.append("      ... ] } }")
        frames.add(arm, 60 - 25 * ease(i / count), 28, (0, 0.11, 0.1, 0.2), "Point at it",
                   "Joint angles are solved.", lambda _, code=code: code,
                   ("--animation", "draw", "--times", f"{time:.4f}"))


def carry(frames):
    stacker = recipe("stacker")
    duration = stacker["animations"][0]["duration"]
    count = 76
    for i in range(count):
        time = duration * i / count
        turn, now = divmod(time, duration / 3)
        code = ['{ "part": "block", "repeat": 3 }', '{ "part": "hand", "reach": { ... } }', "",
                '{ "part": "block", "held": [{', '    "by": "hand",', '    "from": "=cycle * i + 0.7",',
                '    "to": "=cycle * i + 2.1" }] }', "", "grips, measured:"]
        for block in range(3):
            holding = block == turn and 0.7 <= now <= 2.1
            done = block < turn or (block == turn and now > 2.1)
            state = "in hand" if holding else "gap 0.0 mm" if done else "..."
            code.append(("*" if holding else "") + f"  block_{block}  {state}")
        frames.add(stacker, 20 + 20 * ease(i / count), 24, (0, 0.1, 0.03, 0.24), "Hand it over",
                   "Take, carry, put down.", lambda _, code=code: code,
                   ("--animation", "stack", "--times", f"{time:.4f}"))


def move(frames):
    walker = recipe("walker")
    period = walker["animations"][0]["duration"]
    count = 98
    for i in range(count):
        code = ['{ "name": "shin", "repeat": 4,', '  "parent": "thigh",', '  "joint": { "type": "revolute",',
                '    "axis": "x", ... } }', "", '"animations": [{ "name": "trot",', '  "tracks": [',
                '*    { "part": "foot", "reach": {', '*      "stride": { "step": [0, 0, 0.09],',
                '*        "lift": [0, 0.03, 0], ...', "    ... body, head, tail"]
        title, subtitle = "Move it", "Say how feet step. Knees follow."
        if i >= 56:
            title, subtitle = "Create3D", "3D modeling for AI agents."
            code = ["describe > measure > look > fix", "", "MCP server and CLI", "exports GLB and USD, animated",
                    "runs headless, no GPU", "", "*every frame here was built", "*and rendered by create3d-cli"]
        clip = ("--animation", "trot", "--times", f"{i / FPS % period:.4f}")
        frames.add(walker, 75 - 95 * ease(i / count), 14, (0, -0.06, 0, 0.23), title, subtitle,
                   lambda _, code=code: code, clip)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--output", type=Path, default=ROOT / "docs/assets")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        frames = Frames(Path(temp))
        for scene in (assemble, stretch, drill, dress, light, reach, carry, move):
            scene(frames)
        frames.finish()
        source = ["ffmpeg", "-y", "-loglevel", "error", "-framerate", FPS, "-i", f"{temp}/frame-%04d.png"]
        source = [str(part) for part in source]
        subprocess.run([*source, "-c:v", "libx264", "-crf", "18", "-preset", "slow", "-pix_fmt", "yuv420p",
                        "-movflags", "+faststart", args.output / "montage.mp4"], check=True)
        palette = ("split[a][b];[a]palettegen=max_colors=256:stats_mode=full[p];"
                   "[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle")
        subprocess.run([*source, "-filter_complex", palette, args.output / "montage.gif"], check=True)
        print(f"{len(frames.frames)} frames, {len(frames.models)} models built")


if __name__ == "__main__":
    main()
