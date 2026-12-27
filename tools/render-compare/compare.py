#!/usr/bin/env python3
"""Compares the studio renderer with Blender's Cycles on the CPU.

Both get the same model, camera, panorama of light, bounce limit, and number of
threads, and write linear colors. Each is judged against its own long exposure, so
that small differences between material models do not count as noise.

    python3 tools/render-compare/compare.py --blender-python PYTHON --output DIR

PYTHON is a Python with the `bpy` and `numpy` packages; numpy is needed here, too.
"""

import argparse
import json
import os
import subprocess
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blender-python", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--recipes", nargs="+", default=["radio", "walker"])
    parser.add_argument("--view", default="iso")
    parser.add_argument("--size", type=int, default=512)
    parser.add_argument("--samples", type=int, nargs="+", default=[4, 16, 64])
    parser.add_argument("--reference", type=int, default=1024)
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
        ours = json.loads(run(BIN / "examples" / "render_compare", project, args.view,
                              args.size, args.reference, samples, out))
        job = {"glb": str(out / "model.glb"), "output": str(out), "size": args.size,
               "camera": ours["camera"], "half": ours["half"], "samples": args.samples,
               "reference": args.reference, "threads": threads}
        run(args.blender_python, "-I", ROOT / "tools/render-compare/blender_side.py",
            json.dumps(job))
        theirs = json.loads((out / "blender.json").read_text())
        ours_truth = load(out / "ours-reference.bin", args.size)
        their_truth = load(out / "blender-reference.bin", args.size)
        # Leave out edges, where the outlines are mixed in differently.
        mask = (ours_truth[..., 3] > 0.999) & (their_truth[..., 3] > 0.999)
        same = error(ours_truth, their_truth, mask)
        covered = [float(t[..., 3].mean()) for t in (ours_truth, their_truth)]
        table.append({"model": name, "blender": theirs["version"], "coverage": covered,
                      "difference_between_references": same, "runs": []})
        for a, b in zip(ours["runs"], theirs["runs"]):
            n = a["samples"]
            cells = {"samples": n}
            for who, seconds, clean_seconds, truth in (
                ("ours", a["seconds"], a["seconds"] + a["denoise"], ours_truth),
                ("blender", b["seconds"], b["seconds_denoised"], their_truth),
            ):
                raw = load(out / f"{who}-{n}.bin", args.size)
                clean = load(out / f"{who}-{n}-denoised.bin", args.size)
                cells[who] = {
                    "seconds": round(seconds, 3), "error": round(error(raw, truth, mask), 2),
                    "seconds_denoised": round(clean_seconds, 3),
                    "error_denoised": round(error(clean, truth, mask), 2),
                }
            table[-1]["runs"].append(cells)
        print(f"{name}: references differ by {same:.1f}/255, coverage {covered}")
        for row in table[-1]["runs"]:
            print(f"  {row['samples']:4} ours {row['ours']}\n       blender {row['blender']}")
    result = {"size": args.size, "threads": threads, "reference": args.reference, "models": table}
    (args.output / "result.json").write_text(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
