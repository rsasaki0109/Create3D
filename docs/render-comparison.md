# Studio look compared with Blender's Cycles

![Radio and walker, each rendered by Create3D and by Cycles](assets/render-comparison.png)

Left: Create3D. Right: Cycles in Blender 5.3.1. Both with 1024 light paths per pixel and no denoising.

Both renderers got the same model (as GLB), camera, light from all around, and limit of bounces, and ran
on the same 4 CPU threads at 512 x 512 pixels. The finished pictures differ by 2.3 to 2.8
brightness steps of 255 (root mean square), mostly because the two describe materials slightly differently.

Each cell shows the time, and how far the picture still is from the same renderer's own
1024-path picture, in steps of 255. Lower is better for both.

| Model | Paths | Create3D | denoised | Cycles | denoised |
|---|---|---|---|---|---|
| radio | 16 | 0.4 s, 6.6 | 0.5 s, 4.8 | 1.4 s, 10.6 | 2.7 s, 3.6 |
| radio | 64 | 1.3 s, 3.2 | 1.4 s, 3.3 | 3.3 s, 4.1 | 4.7 s, 2.4 |
| radio | 256 | 5.5 s, 1.7 | 5.6 s, 2.0 | 11.6 s, 1.8 | 11.5 s, 1.5 |
| walker | 16 | 0.5 s, 5.2 | 0.6 s, 3.0 | 1.3 s, 8.7 | 2.5 s, 2.2 |
| walker | 64 | 1.5 s, 2.3 | 1.6 s, 1.8 | 3.4 s, 3.4 | 4.5 s, 1.5 |
| walker | 256 | 5.6 s, 1.1 | 5.7 s, 1.1 | 12.1 s, 1.4 | 13.0 s, 1.0 |

What this says, and what it does not:

- With equal paths, Create3D took 38 to 48% of the time of Cycles at 64 and 256 paths, and its
  pictures were less noisy before denoising.
- Blender's denoiser (Open Image Denoise, a neural network) gives better results than ours from equal
  paths. Ours takes about 0.1 s instead of about 1 s. For the radio, ours did not help at
  64 paths and made the picture slightly worse at 256.
- Times include preparing the scene for tracing but not loading the file. Those of Cycles also include
  handing the scene over from Blender and writing an EXR file, which weighs most at few paths.
- These are two small models on one machine without a GPU, measured once. Cycles can use GPUs, which are
  far faster, and does much more: glass, volumes, hair, any lights, shader nodes, huge scenes.

To repeat it, with a Python that has `bpy` and `numpy`:

```bash
cargo build --release -p create3d-cli
cargo build --release -p c3d-project --example render_compare
python3 tools/render-compare/compare.py --blender-python PYTHON --output /tmp/compare --samples 16 64 256
```
