//! Removes the grain that few samples leave.
//!
//! Averages neighbors that show the same surface in similar light, in five rounds
//! reaching farther and farther (Dammertz et al., "Edge-Avoiding À-Trous Wavelet
//! Transform", 2010; variance guidance after Schied et al., 2017). Colors and
//! textures are kept out of it, so only light is smoothed.

use c3d_core::math::Vec3;

use crate::in_parallel;
use crate::studio::{luminance, Developed};

const ROUNDS: usize = 5;
const KERNEL: [f32; 3] = [0.375, 0.25, 0.0625];

/// Kinds of light in a pixel: matte, glossy, and the shade of the floor.
const LAYERS: usize = 3;

#[derive(Clone, Copy, Default)]
struct Light {
    color: Vec3,
    noise: f32,
}

type Layers = [Light; LAYERS];

/// How much of a pixel shows what a layer belongs to.
fn covered(pixel: &Developed, layer: usize) -> f32 {
    if layer == 2 {
        pixel.floor
    } else {
        pixel.object
    }
}

pub(crate) fn denoise(pixels: &mut [Developed], size: usize) {
    let slopes = slopes(pixels, size);
    let mut light: Vec<Layers> = pixels
        .iter()
        .map(|p| {
            let colors = [p.matte, p.glossy, p.shade];
            std::array::from_fn(|i| Light {
                color: colors[i],
                noise: p.noise[i],
            })
        })
        .collect();
    for round in 0..ROUNDS {
        light = smooth(pixels, &slopes, &light, size, 1 << round);
    }
    for (pixel, light) in pixels.iter_mut().zip(light) {
        [pixel.matte, pixel.glossy, pixel.shade] = light.map(|l| l.color);
    }
}

/// Close to `exp(-x)` and much faster.
fn fade(x: f32) -> f32 {
    let v = 1.0 / (1.0 + x * 0.125);
    let v = v * v;
    let v = v * v;
    v * v
}

/// How much depth changes per pixel, the smaller of both sides in each direction.
fn slopes(pixels: &[Developed], size: usize) -> Vec<f32> {
    (0..pixels.len())
        .map(|i| {
            let (x, y) = (i % size, i / size);
            let here = pixels[i].depth;
            let change = |j: usize| (pixels[j].depth - here).abs();
            let either = |low: bool, high: bool, step: usize| match (low, high) {
                (true, true) => change(i - step).min(change(i + step)),
                (true, false) => change(i - step),
                _ => change(i + step),
            };
            let across = either(x > 0, x + 1 < size, 1);
            let down = either(y > 0, y + 1 < size, size);
            across.max(down)
        })
        .collect()
}

fn smooth(
    pixels: &[Developed],
    slopes: &[f32],
    light: &[Layers],
    size: usize,
    step: usize,
) -> Vec<Layers> {
    let rows: Vec<usize> = (0..size).collect();
    let rows = in_parallel(&rows, |y| {
        let row = (0..size).map(|x| {
            let i = y * size + x;
            let (here, own) = (&pixels[i], &light[i]);
            let shown: [bool; LAYERS] = std::array::from_fn(|l| covered(here, l) > 0.0);
            if shown == [false; LAYERS] {
                return *own;
            }
            // Noise estimates are noisy themselves; use the neighborhood's.
            let mut scale = [0.0; LAYERS];
            let mut noisy = false;
            for (layer, scale) in scale.iter_mut().enumerate().filter(|(l, _)| shown[*l]) {
                let (mut noise, mut total) = (0.0, 0.0);
                for sy in y.saturating_sub(1)..=(y + 1).min(size - 1) {
                    for sx in x.saturating_sub(1)..=(x + 1).min(size - 1) {
                        let j = sy * size + sx;
                        let w = covered(&pixels[j], layer);
                        noise += light[j][layer].noise * w;
                        total += w;
                    }
                }
                noisy |= noise > 0.0;
                *scale = 1.0 / (2.0 * (noise / total).sqrt() + 1e-3);
            }
            if !noisy {
                return *own;
            }
            let brightness = own.map(|l| luminance(l.color));
            let mut sums = [Light::default(); LAYERS];
            let mut totals = [0.0; LAYERS];
            for dy in -2i32..=2 {
                let sy = *y as i32 + dy * step as i32;
                if sy < 0 || sy >= size as i32 {
                    continue;
                }
                for dx in -2i32..=2 {
                    let sx = x as i32 + dx * step as i32;
                    if sx < 0 || sx >= size as i32 {
                        continue;
                    }
                    let j = sy as usize * size + sx as usize;
                    let there = &pixels[j];
                    let near =
                        KERNEL[dx.unsigned_abs() as usize] * KERNEL[dy.unsigned_abs() as usize];
                    // Same surface? Shared by all layers; reflections are pickier.
                    let (mut aligned, mut same) = (1.0, near);
                    if j != i {
                        let facing = here.normal.dot(there.normal);
                        if facing < 0.9 {
                            continue;
                        }
                        aligned = facing.powi(64);
                        let away = ((dx * dx + dy * dy) as f32).sqrt() * step as f32;
                        let depth = (there.depth - here.depth).abs();
                        let allowed = slopes[i] * away * 1.5 + here.depth * 1e-4;
                        same *= aligned * fade(depth / allowed);
                    }
                    for layer in (0..LAYERS).filter(|l| shown[*l]) {
                        let other = &light[j][layer];
                        let mut w = same * covered(there, layer);
                        if w <= 0.0 {
                            continue;
                        }
                        if layer == 1 {
                            w *= aligned;
                        }
                        if j != i {
                            let off = (luminance(other.color) - brightness[layer]).abs();
                            w *= fade(off * scale[layer]);
                        }
                        sums[layer].color += other.color * w;
                        sums[layer].noise += other.noise * w * w;
                        totals[layer] += w;
                    }
                }
            }
            std::array::from_fn(|layer| {
                if !shown[layer] {
                    return own[layer];
                }
                let (sum, total) = (&sums[layer], totals[layer]);
                Light {
                    color: sum.color / total,
                    noise: sum.noise / (total * total),
                }
            })
        });
        row.collect::<Vec<_>>()
    });
    rows.concat()
}
