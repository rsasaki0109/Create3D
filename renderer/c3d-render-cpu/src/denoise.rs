//! Removes the grain that few samples leave.
//!
//! First, it averages neighbors that show the same surface in similar light, in rounds
//! reaching farther and farther (Dammertz et al., "Edge-Avoiding À-Trous Wavelet
//! Transform", 2010; variance guidance after Schied et al., 2017). Colors and
//! textures are kept out of it, so only light is smoothed.
//!
//! That blurs edges, where a pixel shows several surfaces. So the result only serves to
//! tell which neighbors get similar light. From their untouched light, a second step
//! finds how light depends on place, depth, and normal, and reads off the pixel's own
//! (after Bitterli et al., "Nonlinearly Weighted First-order Regression for Denoising
//! Monte Carlo Renderings", 2016). A pixel on an edge is a mixture of both sides in its
//! normal and depth as well as in its light, so it comes out right, too.

use c3d_core::math::Vec3;
use c3d_core::parallel::parallel_map;

use crate::studio::{luminance, Developed};

const ROUNDS: usize = 3;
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

/// With `quick`, only the first step runs, in about a third of the time.
pub(crate) fn denoise(pixels: &mut [Developed], size: usize, quick: bool) {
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
    share_noise(pixels, &mut light, size);
    let raw = light.clone();
    for round in 0..ROUNDS {
        light = smooth(pixels, &slopes, &light, size, 1 << round);
    }
    if !quick {
        light = fit(pixels, &slopes, &raw, &light, size);
    }
    for (pixel, light) in pixels.iter_mut().zip(light) {
        [pixel.matte, pixel.glossy, pixel.shade] = light.map(|l| l.color);
    }
}

/// Expect at least as much noise in the shade of the floor as there is around a pixel.
/// Where all of a few samples missed an object, a pixel's own estimate is zero, but wrong.
fn share_noise(pixels: &[Developed], light: &mut [Layers], size: usize) {
    let (layer, reach) = (2, 2);
    let mut sums: Vec<[f32; 2]> = light
        .iter()
        .zip(pixels)
        .map(|(light, pixel)| {
            let part = covered(pixel, layer);
            [light[layer].noise * part, part]
        })
        .collect();
    // Along rows, then along columns.
    for (step, line) in [(1, size), (size, 1)] {
        let before = sums.clone();
        for (i, sum) in sums.iter_mut().enumerate() {
            let at = i / step % size;
            let start = i / line % size * line;
            let range = at.saturating_sub(reach)..(at + reach + 1).min(size);
            *sum = range.fold([0.0; 2], |sum, k| {
                let [noise, part] = before[start + k * step];
                [sum[0] + noise, sum[1] + part]
            });
        }
    }
    for (light, [noise, part]) in light.iter_mut().zip(sums) {
        if part > 0.0 {
            light[layer].noise = light[layer].noise.max(noise / part);
        }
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

/// How far [`fit`] looks, in pixels.
const REACH: i32 = 4;
/// What light may depend on: nothing, normal, depth, and place.
const CAUSES: usize = 7;

/// Light by weighted linear regression over the neighborhood of each pixel.
/// `guide` is a smooth version of `raw` and decides which neighbors count.
fn fit(
    pixels: &[Developed],
    slopes: &[f32],
    raw: &[Layers],
    guide: &[Layers],
    size: usize,
) -> Vec<Layers> {
    let rows: Vec<usize> = (0..size).collect();
    let rows = parallel_map(&rows, |&y| {
        let row = (0..size).map(|x| {
            let i = y * size + x;
            let here = &pixels[i];
            let mut result = guide[i];
            // An open floor has no noise and needs no work.
            let wanted: [bool; LAYERS] = std::array::from_fn(|l| {
                covered(here, l) > 0.0 && (l < 2 || guide[i][l].noise > 0.0)
            });
            if wanted == [false; LAYERS] {
                return result;
            }
            let brightness = guide[i].map(|l| luminance(l.color));
            let scale: [f32; LAYERS] = std::array::from_fn(|l| {
                let noise = guide[i][l].noise + raw[i][l].noise * 0.25;
                1.0 / (2.0 * noise.sqrt() + 0.005)
            });
            let deep = 1.0 / (slopes[i] * REACH as f32 + here.depth * 1e-3);
            let mut sums = [Regression::default(); LAYERS];
            for dy in -REACH..=REACH {
                for dx in -REACH..=REACH {
                    let (sx, sy) = (x as i32 + dx, y as i32 + dy);
                    if sx < 0 || sy < 0 || sx >= size as i32 || sy >= size as i32 {
                        continue;
                    }
                    let j = sy as usize * size + sx as usize;
                    let there = &pixels[j];
                    let (u, v) = (dx as f32 / REACH as f32, dy as f32 / REACH as f32);
                    let turn = there.mixed - here.mixed;
                    let depth = ((there.depth - here.depth) * deep).clamp(-3.0, 3.0);
                    let same = fade(u * u + v * v + 3.0 * turn.length_squared());
                    let causes = [1.0, turn.x, turn.y, turn.z, depth, u, v, 0.0];
                    for layer in (0..LAYERS).filter(|l| wanted[*l]) {
                        let part = covered(there, layer);
                        let off = luminance(guide[j][layer].color) - brightness[layer];
                        let weight = same * part * fade((off * scale[layer]).powi(2));
                        if weight > 1e-4 {
                            sums[layer].add(weight, &causes, raw[j][layer].color);
                        }
                    }
                }
            }
            for layer in (0..LAYERS).filter(|l| wanted[*l]) {
                result[layer].color = sums[layer].here().max(Vec3::ZERO);
            }
            result
        });
        row.collect::<Vec<_>>()
    });
    rows.concat()
}

/// Weighted least squares for light as a linear function of its causes.
#[derive(Clone, Copy, Default)]
struct Regression {
    /// Causes times causes, a symmetric matrix with an unused column, and red, green,
    /// and blue times causes. Rows of eight are quick to add up.
    causes: [[f32; 8]; CAUSES],
    light: [[f32; 8]; 3],
}

impl Regression {
    fn add(&mut self, weight: f32, causes: &[f32; 8], light: Vec3) {
        let light = light.to_array();
        let rows = self.causes.iter_mut().chain(&mut self.light);
        for (row, value) in rows.zip(causes[..CAUSES].iter().chain(&light)) {
            let weighted = weight * value;
            for (sum, cause) in row.iter_mut().zip(causes) {
                *sum += weighted * cause;
            }
        }
    }

    /// Light where all causes but the first are zero.
    fn here(self) -> Vec3 {
        let (mut a, mut b) = (self.causes, self.light);
        // Prefer no dependence where the neighborhood says little about it.
        let total = a[0][0];
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += total * if i == 0 { 1e-6 } else { 1e-4 };
        }
        // Eliminate from the last cause to the first, which is the one asked for.
        for k in (1..CAUSES).rev() {
            let pivot = a[k];
            for row in a[..k].iter_mut().chain(&mut b) {
                let share = row[k] / pivot[k];
                for (value, other) in row[..k].iter_mut().zip(&pivot) {
                    *value -= share * other;
                }
            }
        }
        Vec3::from(b.map(|row| row[0])) / a[0][0].max(total * 1e-6)
    }
}

fn smooth(
    pixels: &[Developed],
    slopes: &[f32],
    light: &[Layers],
    size: usize,
    step: usize,
) -> Vec<Layers> {
    let rows: Vec<usize> = (0..size).collect();
    let rows = parallel_map(&rows, |y| {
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
