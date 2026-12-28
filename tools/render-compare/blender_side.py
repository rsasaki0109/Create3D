"""Blender's side of compare.py: renders the same scene with Cycles on the CPU.

Runs in a Python that has the `bpy` package. Takes one JSON argument.
"""

import json
import math
import sys
import time

import bpy
import numpy as np
from mathutils import Matrix, Vector


def main():
    job = json.loads(sys.argv[1])
    out, size = job["output"], job["size"]
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=job["glb"])
    scene = bpy.context.scene
    scene.frame_set(0)
    for thing in scene.objects:
        thing.animation_data_clear()

    # Blender has +Z up.
    turn = Matrix(((1, 0, 0), (0, 0, -1), (0, 1, 0)))
    eye, right, up, forward = (turn @ Vector(v) for v in job["camera"])
    data = bpy.data.cameras.new("camera")
    data.angle = 2 * math.atan(job["half"])
    radius = eye.length
    data.clip_start, data.clip_end = radius * 1e-3, radius * 1e3
    camera = bpy.data.objects.new("camera", data)
    axes = Matrix((right, up, -forward)).transposed().to_4x4()
    axes.translation = eye
    camera.matrix_world = axes
    scene.collection.objects.link(camera)
    scene.camera = camera

    room = np.fromfile(f"{out}/room.bin", dtype="<f4")
    width = int(math.sqrt(room.size / 4 * 2))
    # Ours is centered on -Z, Blender's +Y; Blender's own on +X.
    room = np.roll(room.reshape(width // 2, width, 4), -width // 4, axis=1).ravel()
    image = bpy.data.images.new("room", width, width // 2, float_buffer=True, is_data=True)
    image.pixels.foreach_set(room)
    image.update()
    world = bpy.data.worlds.new("room")
    scene.world = world
    world.use_nodes = True
    nodes = world.node_tree.nodes
    texture = nodes.new("ShaderNodeTexEnvironment")
    texture.image = image
    world.node_tree.links.new(texture.outputs["Color"], nodes["Background"].inputs["Color"])

    render, cycles = scene.render, scene.cycles
    render.engine = "CYCLES"
    cycles.device = "CPU"
    render.threads_mode, render.threads = "FIXED", job["threads"]
    render.resolution_x = render.resolution_y = size
    render.resolution_percentage = 100
    render.film_transparent = True
    cycles.use_adaptive_sampling = False
    cycles.max_bounces = cycles.diffuse_bounces = cycles.glossy_bounces = 4
    cycles.pixel_filter_type = "BOX"
    render.image_settings.file_format = "OPEN_EXR"
    render.image_settings.color_depth = "32"
    render.use_persistent_data = False

    def shoot(name, samples, denoise, seed):
        cycles.samples, cycles.seed, cycles.use_denoising = samples, seed, denoise
        render.filepath = f"{out}/{name}.exr"
        start = time.perf_counter()
        bpy.ops.render.render(write_still=True)
        seconds = time.perf_counter() - start
        loaded = bpy.data.images.load(render.filepath)
        pixels = np.empty(size * size * 4, dtype=np.float32)
        loaded.pixels.foreach_get(pixels)
        pixels = pixels.reshape(size, size, 4)[::-1]
        pixels.astype("<f4").tofile(f"{out}/{name}.bin")
        bpy.data.images.remove(loaded)
        return seconds

    if job.get("picture"):
        # From nothing to a picture file, as someone would use it.
        cycles.samples, cycles.use_denoising = job["samples"][0], True
        render.image_settings.file_format = "PNG"
        render.image_settings.color_depth = "8"
        render.filepath = job["picture"]
        bpy.ops.render.render(write_still=True)
        return

    shoot("blender-warmup", 1, False, 9)
    runs = []
    for samples in job["samples"]:
        runs.append({
            "samples": samples,
            "seconds": shoot(f"blender-{samples}", samples, False, 0),
            "seconds_denoised": shoot(f"blender-{samples}-denoised", samples, True, 0),
        })
    if job["reference"]:
        shoot("blender-reference", job["reference"], False, 1)
    with open(f"{out}/blender.json", "w") as file:
        json.dump({"version": bpy.app.version_string, "runs": runs}, file)


main()
