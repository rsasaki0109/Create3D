# Studio look compared with Blender's Cycles

![Six models rendered by Create3D and by Cycles, side by side in time](assets/render-race.gif)

Without a GPU, Create3D goes from starting the program to a finished picture in less than half the time of
Cycles in Blender 5.3.1: 11.9 s instead of 28.0 s for the six sample models together.

Both renderers got the same model, camera, light from all around, and limit of bounces, and ran
on the same 4 CPU cores (Intel Xeon, 2.3 GHz) at 512 x 512 pixels, taking turns. All times are the middle one of three.

## From start to picture

Starting the program, loading the model, tracing 64 light paths per pixel, removing noise, and saving a PNG:

| Model | Create3D | Cycles | |
|---|---|---|---|
| arm | 1.3 s | 3.1 s | 2.4x |
| bored-cube | 3.9 s | 8.5 s | 2.2x |
| quadcopter | 1.4 s | 3.6 s | 2.6x |
| radio | 1.4 s | 3.8 s | 2.7x |
| stacker | 2.4 s | 5.3 s | 2.2x |
| walker | 1.5 s | 3.7 s | 2.4x |

Create3D opens its own project, and Blender runs as the Python module `bpy` and imports a GLB, as a script
or an agent would use each. The window of Blender is not involved.

## Rendering alone

Each cell shows the time, and how far the picture still is from the same renderer's own
1024-path picture, in brightness steps of 255 (root mean square). Lower is better for both.

| Model | Paths | Create3D | denoised | Cycles | denoised |
|---|---|---|---|---|---|
| arm | 16 | 0.3 s, 5.7 | 0.4 s, 2.6 | 0.9 s, 8.7 | 1.1 s, 2.2 |
| arm | 64 | 1.1 s, 2.5 | 1.2 s, 1.7 | 2.3 s, 3.4 | 2.4 s, 1.6 |
| arm | 256 | 4.2 s, 1.3 | 4.3 s, 1.2 | 7.6 s, 1.5 | 8.2 s, 1.1 |
| bored-cube | 16 | 0.9 s, 5.9 | 1.0 s, 1.3 | 2.2 s, 8.3 | 2.6 s, 1.1 |
| bored-cube | 64 | 3.4 s, 2.8 | 3.5 s, 0.9 | 7.6 s, 3.3 | 7.7 s, 0.9 |
| bored-cube | 256 | 13.6 s, 1.4 | 13.7 s, 0.8 | 33.3 s, 1.5 | 32.0 s, 0.8 |
| quadcopter | 16 | 0.4 s, 4.1 | 0.4 s, 2.6 | 1.0 s, 6.4 | 1.2 s, 2.4 |
| quadcopter | 64 | 1.2 s, 1.8 | 1.3 s, 1.5 | 2.6 s, 2.4 | 2.8 s, 1.6 |
| quadcopter | 256 | 4.9 s, 0.9 | 5.0 s, 0.9 | 8.7 s, 1.1 | 8.3 s, 1.1 |
| radio | 16 | 0.3 s, 6.6 | 0.4 s, 4.7 | 1.2 s, 10.6 | 1.3 s, 3.6 |
| radio | 64 | 1.2 s, 3.2 | 1.2 s, 3.2 | 2.9 s, 4.1 | 3.0 s, 2.4 |
| radio | 256 | 4.7 s, 1.7 | 4.7 s, 2.0 | 10.2 s, 1.8 | 9.3 s, 1.5 |
| stacker | 16 | 0.6 s, 5.7 | 0.7 s, 2.3 | 1.4 s, 9.4 | 1.8 s, 1.9 |
| stacker | 64 | 2.0 s, 2.5 | 2.1 s, 1.4 | 4.1 s, 3.5 | 4.9 s, 1.3 |
| stacker | 256 | 8.0 s, 1.2 | 8.1 s, 1.0 | 16.0 s, 1.6 | 16.5 s, 1.0 |
| walker | 16 | 0.4 s, 5.3 | 0.5 s, 2.9 | 1.3 s, 8.7 | 1.3 s, 2.2 |
| walker | 64 | 1.4 s, 2.3 | 1.4 s, 1.8 | 3.1 s, 3.4 | 3.1 s, 1.5 |
| walker | 256 | 5.0 s, 1.1 | 5.1 s, 1.1 | 10.1 s, 1.4 | 10.6 s, 1.0 |

What this says, and what it does not:

- With equal paths, Cycles took 1.8 to 3.5 times as long as Create3D, and its pictures were noisier before denoising.
- Blender's denoiser (Open Image Denoise, a neural network) is better than ours: from equal paths, its pictures
  were mostly closer to the finished one. Ours made the radio slightly worse at 256 paths.
- For pictures as good as the denoised ones of Cycles, Create3D needs more paths. At the quality Cycles reaches
  with 16 or 64 paths, Cycles still took 1.3 to 2.5 times as long, going by the times between those measured.
  At the quality it reaches with 256, Create3D got there for two of the six models, and 256 paths were not enough for the others.
- Times for rendering include preparing the scene for tracing but not loading the file. Those of Cycles also include
  handing the scene over from Blender and writing an EXR file, which weighs most at few paths.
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
