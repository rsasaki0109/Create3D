# Studio look compared with Blender's Cycles

![Six models rendered by Create3D and by Cycles, side by side in time](assets/render-race.gif)

Without a GPU, Create3D goes from starting the program to a finished picture in less than half the time of
Cycles in Blender 5.3.1: 10.9 s instead of 24.2 s for the six sample models together. For pictures as good as
those Cycles makes from 64 light paths per pixel, tracing and denoising take it about a third of the time.

Both renderers got the same model, camera, light from all around, and limit of bounces, and ran
on the same 4 CPU cores (Intel Xeon, 2.3 GHz) at 512 x 512 pixels, taking turns. All times are the middle one of three.

## From start to picture

Starting the program, loading the model, tracing 64 light paths per pixel, removing noise, and saving a PNG:

| Model | Create3D | Cycles | |
|---|---|---|---|
| arm | 1.3 s | 3.1 s | 2.4x |
| bored-cube | 3.8 s | 7.9 s | 2.1x |
| quadcopter | 1.2 s | 2.7 s | 2.2x |
| radio | 1.2 s | 2.9 s | 2.4x |
| stacker | 2.0 s | 4.3 s | 2.1x |
| walker | 1.4 s | 3.3 s | 2.3x |

Create3D opens its own project, and Blender runs as the Python module `bpy` and imports a GLB, as a script
or an agent would use each. The window of Blender is not involved.

## Rendering alone

Each cell shows the time, and how far the picture still is from the same renderer's own
1024-path picture, in brightness steps of 255 (root mean square). Lower is better for both.

| Model | Paths | Create3D | denoised | Cycles | denoised |
|---|---|---|---|---|---|
| arm | 16 | 0.3 s, 5.7 | 0.4 s, 2.1 | 0.9 s, 8.7 | 1.1 s, 2.2 |
| arm | 64 | 1.1 s, 2.5 | 1.2 s, 1.2 | 2.3 s, 3.4 | 2.4 s, 1.6 |
| arm | 256 | 4.2 s, 1.3 | 4.4 s, 0.9 | 7.7 s, 1.5 | 8.1 s, 1.1 |
| bored-cube | 16 | 0.9 s, 5.9 | 1.2 s, 1.2 | 2.1 s, 8.3 | 2.3 s, 1.1 |
| bored-cube | 64 | 3.4 s, 2.8 | 3.7 s, 0.8 | 7.0 s, 3.3 | 7.3 s, 0.9 |
| bored-cube | 256 | 13.5 s, 1.4 | 13.7 s, 0.7 | 26.4 s, 1.5 | 26.9 s, 0.8 |
| quadcopter | 16 | 0.3 s, 4.1 | 0.4 s, 1.9 | 0.8 s, 6.4 | 1.0 s, 2.4 |
| quadcopter | 64 | 1.0 s, 1.8 | 1.1 s, 1.0 | 1.9 s, 2.4 | 2.1 s, 1.6 |
| quadcopter | 256 | 3.9 s, 0.9 | 4.0 s, 0.7 | 6.4 s, 1.1 | 6.6 s, 1.1 |
| radio | 16 | 0.3 s, 6.6 | 0.4 s, 3.0 | 0.9 s, 10.6 | 1.0 s, 3.6 |
| radio | 64 | 1.0 s, 3.2 | 1.1 s, 1.9 | 2.2 s, 4.1 | 2.4 s, 2.4 |
| radio | 256 | 3.9 s, 1.7 | 4.0 s, 1.2 | 7.4 s, 1.8 | 7.8 s, 1.5 |
| stacker | 16 | 0.5 s, 5.7 | 0.6 s, 1.7 | 1.2 s, 9.4 | 1.4 s, 1.9 |
| stacker | 64 | 1.8 s, 2.5 | 1.9 s, 1.0 | 3.5 s, 3.5 | 3.8 s, 1.3 |
| stacker | 256 | 7.0 s, 1.2 | 7.1 s, 0.7 | 12.5 s, 1.6 | 13.2 s, 1.0 |
| walker | 16 | 0.4 s, 5.3 | 0.5 s, 2.0 | 0.9 s, 8.7 | 1.1 s, 2.2 |
| walker | 64 | 1.2 s, 2.3 | 1.3 s, 1.2 | 2.4 s, 3.4 | 2.6 s, 1.5 |
| walker | 256 | 4.4 s, 1.1 | 4.5 s, 0.8 | 8.2 s, 1.4 | 8.6 s, 1.0 |

Time until the picture is as good as the denoised one Cycles makes from 16, 64, or 256 paths, Create3D first, going
by the times between those measured:

| Model | as Cycles with 16 | with 64 | with 256 |
|---|---|---|---|
| arm | 0.4 s, 1.1 s, 2.5x | 0.8 s, 2.4 s, 3.2x | 1.8 s, 8.1 s, 4.6x |
| bored-cube | 1.6 s, 2.3 s, 1.5x | 2.6 s, 7.3 s, 2.8x | 5.0 s, 26.9 s, 5.4x |
| quadcopter | 0.4 s, 1.0 s, 2.4x | 0.5 s, 2.1 s, 4.3x | 1.0 s, 6.6 s, 6.6x |
| radio | 0.4 s, 1.0 s, 2.7x | 0.7 s, 2.4 s, 3.5x | 2.2 s, 7.8 s, 3.6x |
| stacker | 0.7 s, 1.4 s, 2.1x | 1.1 s, 3.8 s, 3.4x | 1.9 s, 13.2 s, 7.0x |
| walker | 0.5 s, 1.1 s, 2.3x | 0.8 s, 2.6 s, 3.2x | 2.3 s, 8.6 s, 3.7x |

What this says, and what it does not:

- With equal paths, Cycles took 1.6 to 3.1 times as long as Create3D, and its pictures were noisier before denoising.
- Denoised pictures of Create3D were closer to the finished ones than those of Cycles, which uses Open Image Denoise,
  a neural network. The one exception is the cube at 16 paths. Ours is made for this kind of scene and was tuned on these six
  models; on other views and another model it was better than its predecessor every time, but was not compared with Cycles.
  With only a few paths per pixel, a neural network may well do better.
- Times for rendering include preparing the scene for tracing but not loading the file. Those of Cycles also include
  handing the scene over from Blender and writing an EXR file, which weighs most at few paths.
- All of this is about the native program. The packages for Claude Desktop and Claude Code run as WebAssembly on a
  single core so far, and took 4.2 to 4.6 times as long for studio pictures of three other models.
- These are small models on one machine without a GPU. **Cycles can use GPUs, which are far faster; Create3D cannot.**
  Cycles also does much more: glass, volumes, hair, any lights, shader nodes, huge scenes.

## The pictures

![Radio and walker, each rendered by Create3D and by Cycles](assets/render-comparison.png)

Left: Create3D. Right: Cycles. Both with 1024 light paths per pixel and no denoising. For the six models, the
finished pictures differ by 2.0 to 3.3 brightness steps of 255, mostly because the two describe materials
slightly differently.

## Repeat it

With a Python that has `bpy` and `numpy`, and nothing else running:

```bash
cargo build --release -p create3d-cli
cargo build --release -p c3d-project --example render_compare
python3 tools/render-compare/compare.py --blender-python PYTHON --output /tmp/compare
python3 tools/render-compare/race.py --input /tmp/compare --output docs/assets/render-race.gif
```
