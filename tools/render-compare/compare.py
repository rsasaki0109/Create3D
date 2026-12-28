#!/usr/bin/env python3
"""Compares the studio renderer with Blender's Cycles on the CPU.

Both get the same model, camera, panorama of light, bounce limit, and number of
threads, and write linear colors. Each is judged against its own long exposure, so
that small differences between material models do not count as noise. They take turns
several times, and the middle time counts. Also measures the whole way from starting the
program to a picture file. Nothing else should run meanwhile.

    python3 tools/render-compare/compare.py --blender-python PYTHON --output DIR

PYTHON is a Python with the `bpy` and `numpy` packages; numpy is needed here, too.
"""

import argparse
import json
import math
import os
import statistics
import subprocess
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target" / "release"


def run(*command):
    done = subprocess.run([str(c) for c in command], capture_output=True, text=True)
    if done.returncode:
        raise SystemExit(done.stdout[-2000:] + done.stderr[-4000:])
    return done.stdout


def still(path):
    """Take the animations out of a GLB, so that both show the model at rest."""
    data = path.read_bytes()
    length = int.from_bytes(data[12:16], "little")
    document = json.loads(data[20:20 + length])
    document.pop("animations", None)
    text = json.dumps(document).encode()
    text += b" " * (-len(text) % 4)
    rest = data[20 + length:]
    size = 20 + len(text) + len(rest)
    path.write_bytes(data[:8] + size.to_bytes(4, "little")
                     + len(text).to_bytes(4, "little") + data[16:20] + text + rest)


def load(path, size):
    return np.fromfile(path, dtype="<f4").reshape(size, size, 4)


def screen(light):
    """Linear light to what a screen shows, 0 to 1."""
    light = np.clip(light, 0, 1)
    return np.where(light <= 0.0031308, light * 12.92, 1.055 * light ** (1 / 2.4) - 0.055)


def error(picture, reference, mask):
    """Typical difference in screen brightness steps, of 255."""
    off = screen(picture[..., :3]) - screen(reference[..., :3])
    return float(np.sqrt((off[mask] ** 2).mean()) * 255)


def seconds_to_reach(goal, runs, who):
    """Time until pictures are as good as `goal`, between or just beyond the runs measured."""
    best = math.inf
    for kind in ("", "_denoised"):
        points = [(math.log(r[who]["error" + kind]), math.log(r[who]["seconds" + kind])) for r in runs]
        points.sort(reverse=True)
        for (e0, t0), (e1, t1) in zip(points, points[1:]):
            if e1 <= math.log(goal) <= e0 and e0 > e1:
                best = min(best, math.exp(t0 + (t1 - t0) * (e0 - math.log(goal)) / (e0 - e1)))
        if points[0][0] <= math.log(goal):
            best = min(best, math.exp(points[0][1]))
    return None if best == math.inf else round(best, 2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blender-python", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--recipes", nargs="+", default=["arm", "bored-cube", "quadcopter", "radio", "stacker", "walker"])
    parser.add_argument("--view", default="iso")
    parser.add_argument("--size", type=int, default=512)
    parser.add_argument("--samples", type=int, nargs="+", default=[16, 64, 256])
    parser.add_argument("--reference", type=int, default=1024)
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--start-samples", type=int, default=64)
    args = parser.parse_args()
    threads = os.cpu_count()
    table = []
    for name in args.recipes:
        out = (args.output / name).resolve()
        out.mkdir(parents=True, exist_ok=True)
        project = out / "model.c3d"
        cli = BIN / "create3d-cli"
        recipe = ROOT / "samples" / "recipes" / f"{name}.json"
        run(cli, "build", "--recipe", recipe, "--output", project)
        run(cli, "export-gltf", "--project", project, "--output", out / "model.glb")
        still(out / "model.glb")
        samples = ",".join(map(str, args.samples))
        script = ROOT / "tools/render-compare/blender_side.py"
        rounds, starts = [], {"ours": [], "blender": []}
        for turn in range(args.repeat):
            reference = 0 if turn else args.reference
            ours = json.loads(run(BIN / "examples" / "render_compare", project, args.view,
                                  args.size, reference, samples, out))
            job = {"glb": str(out / "model.glb"), "output": str(out), "size": args.size,
                   "camera": ours["camera"], "half": ours["half"], "samples": args.samples,
                   "reference": reference, "threads": threads}
            run(args.blender_python, "-I", script, json.dumps(job))
            theirs = json.loads((out / "blender.json").read_text())
            rounds.append((ours["runs"], theirs["runs"]))
            start = time.perf_counter()
            run(cli, "render", "--project", project, "--views", args.view, "--size", args.size,
                "--look", "studio", "--no-floor", "--samples", args.start_samples, "--output", out / "ours.png")
            starts["ours"].append(time.perf_counter() - start)
            once = {**job, "samples": [args.start_samples], "picture": str(out / "blender.png")}
            start = time.perf_counter()
            run(args.blender_python, "-I", script, json.dumps(once))
            starts["blender"].append(time.perf_counter() - start)
        # The middle time of each kind of run.
        for side, group in enumerate((ours["runs"], theirs["runs"])):
            for i, item in enumerate(group):
                for key in item:
                    item[key] = statistics.median(r[side][i][key] for r in rounds)
                each = [r[side][i]["seconds"] for r in rounds]
                item["spread"] = [round(min(each), 2), round(max(each), 2)]
        ours_truth = load(out / "ours-reference.bin", args.size)
        their_truth = load(out / "blender-reference.bin", args.size)
        # Leave out edges, where the outlines are mixed in differently.
        mask = (ours_truth[..., 3] > 0.999) & (their_truth[..., 3] > 0.999)
        same = error(ours_truth, their_truth, mask)
        covered = [float(t[..., 3].mean()) for t in (ours_truth, their_truth)]
        table.append({"model": name, "blender": theirs["version"], "coverage": covered,
                      "difference_between_references": same,
                      "from_start": {who: round(statistics.median(t), 2) for who, t in starts.items()},
                      "runs": []})
        for a, b in zip(ours["runs"], theirs["runs"]):
            n = a["samples"]
            cells = {"samples": n}
            for who, seconds, clean_seconds, spread, truth in (
                ("ours", a["seconds"], a["seconds"] + a["denoise"], a["spread"], ours_truth),
                ("blender", b["seconds"], b["seconds_denoised"], b["spread"], their_truth),
            ):
                raw = load(out / f"{who}-{n}.bin", args.size)
                clean = load(out / f"{who}-{n}-denoised.bin", args.size)
                cells[who] = {
                    "seconds": round(seconds, 3), "spread": spread, "error": round(error(raw, truth, mask), 2),
                    "seconds_denoised": round(clean_seconds, 3),
                    "error_denoised": round(error(clean, truth, mask), 2),
                }
            table[-1]["runs"].append(cells)
        runs = table[-1]["runs"]
        # As good as Cycles at its best, with its denoiser.
        table[-1]["same_quality"] = [
            {"as": r["samples"], "error": r["blender"]["error_denoised"], "blender": r["blender"]["seconds_denoised"],
             "ours": seconds_to_reach(r["blender"]["error_denoised"], runs, "ours")} for r in runs]
        print(f"{name}: from start {table[-1]['from_start']}, same quality {table[-1]['same_quality']}")
        print(f"{name}: references differ by {same:.1f}/255, coverage {covered}")
        for row in table[-1]["runs"]:
            print(f"  {row['samples']:4} ours {row['ours']}\n       blender {row['blender']}")
    result = {"size": args.size, "threads": threads, "reference": args.reference, "models": table}
    (args.output / "result.json").write_text(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
