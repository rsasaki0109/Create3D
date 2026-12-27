//! Seamless procedural textures.
//!
//! Agents cannot easily paint images, but they can name a pattern. Every pattern
//! repeats without a visible seam and is identical on every machine.

#![warn(missing_docs)]

use std::f32::consts::TAU;

use image::{Rgb, RgbImage};
use serde::{Deserialize, Serialize};

/// Edge length of a baked tile, in pixels.
pub const TILE_PIXELS: u32 = 512;

/// Built-in patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    /// Two by two squares.
    Checker,
    /// One vertical band of each color.
    Stripes,
    /// One round dot on a background.
    Dots,
    /// One square with a thin border: tiles, panels, grids.
    Grid,
    /// Six rows of bricks with mortar.
    Bricks,
    /// Four planks with grain running along the horizontal.
    Wood,
    /// Soft cloudy mottling: stone, concrete, leather.
    Noise,
    /// Fine horizontal scratches: brushed metal.
    Brushed,
    /// Eight by eight over-under threads: fabric, carbon fiber.
    Weave,
}

impl Pattern {
    /// Colors used when a recipe gives none, linear RGB.
    pub fn default_colors(self) -> [[f32; 3]; 2] {
        match self {
            Pattern::Checker => [[0.85, 0.85, 0.85], [0.05, 0.05, 0.05]],
            Pattern::Stripes => [[0.85, 0.85, 0.85], [0.1, 0.2, 0.5]],
            Pattern::Dots => [[0.85, 0.85, 0.85], [0.6, 0.05, 0.05]],
            Pattern::Grid => [[0.7, 0.7, 0.7], [0.15, 0.15, 0.15]],
            Pattern::Bricks => [[0.38, 0.09, 0.05], [0.5, 0.48, 0.44]],
            Pattern::Wood => [[0.42, 0.21, 0.09], [0.16, 0.065, 0.025]],
            Pattern::Noise => [[0.5, 0.49, 0.47], [0.28, 0.27, 0.26]],
            Pattern::Brushed => [[0.75, 0.76, 0.78], [0.5, 0.51, 0.53]],
            Pattern::Weave => [[0.09, 0.09, 0.1], [0.02, 0.02, 0.025]],
        }
    }

    /// Bake one tile. `colors` are linear RGB; the image is sRGB.
    pub fn bake(self, colors: [[f32; 3]; 2]) -> RgbImage {
        RgbImage::from_fn(TILE_PIXELS, TILE_PIXELS, |x, y| {
            let at = |v: u32| (v as f32 + 0.5) / TILE_PIXELS as f32;
            let (mix, shade) = self.sample(at(x), at(y));
            Rgb(std::array::from_fn(|i| {
                let linear = (colors[0][i] + (colors[1][i] - colors[0][i]) * mix) * shade;
                (linear_to_srgb(linear) * 255.0).round() as u8
            }))
        })
    }

    /// Blend from the first color to the second, and a brightness factor.
    fn sample(self, u: f32, v: f32) -> (f32, f32) {
        match self {
            Pattern::Checker => (f32::from((u < 0.5) != (v < 0.5)), 1.0),
            Pattern::Stripes => (f32::from(u >= 0.5), 1.0),
            Pattern::Dots => {
                let distance = (u - 0.5).hypot(v - 0.5);
                (1.0 - step(0.297, 0.303, distance), 1.0)
            }
            Pattern::Grid => {
                let edge = u.min(1.0 - u).min(v).min(1.0 - v);
                (1.0 - step(0.018, 0.022, edge), 1.0)
            }
            Pattern::Bricks => {
                let row = (v * 6.0).floor();
                let across = u * 3.0 + if row as i32 % 2 == 0 { 0.0 } else { 0.5 };
                let brick = across.floor().rem_euclid(3.0);
                let (x, y) = (across.fract(), (v * 6.0).fract());
                // Bricks are twice as wide as tall, so mortar is thinner in `x`.
                let edge = (x.min(1.0 - x) * 2.0).min(y.min(1.0 - y));
                let tint = 0.75 + 0.5 * hash(brick as i32, row as i32, 7);
                let mortar = 1.0 - step(0.05, 0.08, edge);
                let grit = 0.9 + 0.2 * noise(u, v, 48, 48, 3);
                (mortar, grit * (tint + (1.0 - tint) * mortar))
            }
            Pattern::Wood => {
                let plank = (v * 4.0).floor();
                let y = (v * 4.0).fract();
                let seed = plank as i32 * 17 + 5;
                let warp = noise(u, v, 3, 8, seed) + 0.4 * noise(u, v, 7, 24, seed);
                let rings = ((y * 3.0 + warp * 2.2) * TAU).sin() * 0.5 + 0.5;
                let fibers = noise(u, v, 12, 220, seed);
                let gap = step(0.0, 0.025, y.min(1.0 - y));
                let tint = 0.85 + 0.3 * hash(plank as i32, 0, 11);
                (
                    (rings * 0.55 + fibers * 0.45).clamp(0.0, 1.0),
                    tint * (0.35 + 0.65 * gap),
                )
            }
            Pattern::Noise => {
                let sum = (0..5).fold(0.0, |sum, octave| {
                    let cells = 4 << octave;
                    sum + noise(u, v, cells, cells, octave) / (2 << octave) as f32
                });
                (step(0.25, 0.72, sum), 1.0)
            }
            Pattern::Brushed => {
                let long = noise(u, v, 3, 256, 1);
                let short = noise(u, v, 11, 170, 2);
                (long * 0.6 + short * 0.4, 1.0)
            }
            Pattern::Weave => {
                let (x, y) = (u * 8.0, v * 8.0);
                let over = (x.floor() as i32 + y.floor() as i32) % 2 == 0;
                let (along, side) = if over {
                    (x.fract(), y.fract())
                } else {
                    (y.fract(), x.fract())
                };
                let round = (side * TAU * 0.5).sin();
                let dip = (along * TAU * 0.5).sin();
                (f32::from(!over), 0.35 + 0.65 * round * (0.5 + 0.5 * dip))
            }
        }
    }
}

/// Encode a linear value in 0..1 as sRGB.
pub fn linear_to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// Decode an sRGB value in 0..1 to linear.
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn step(low: f32, high: f32, v: f32) -> f32 {
    let t = ((v - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Value noise that repeats after `cells_u` by `cells_v` lattice cells.
fn noise(u: f32, v: f32, cells_u: i32, cells_v: i32, seed: i32) -> f32 {
    let (x, y) = (u * cells_u as f32, v * cells_v as f32);
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let corner = |dx: i32, dy: i32| {
        hash(
            (ix + dx).rem_euclid(cells_u),
            (iy + dy).rem_euclid(cells_v),
            seed,
        )
    };
    let (fx, fy) = (step(0.0, 1.0, x.fract()), step(0.0, 1.0, y.fract()));
    let top = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * fx;
    let bottom = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * fx;
    top + (bottom - top) * fy
}

/// Repeatable pseudo-random value in 0..1.
fn hash(x: i32, y: i32, seed: i32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add((y as u32).wrapping_mul(0x85EB_CA77))
        .wrapping_add((seed as u32).wrapping_mul(0xC2B2_AE3D));
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) >> 8) as f32 / (1 << 24) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOFT: [Pattern; 3] = [Pattern::Noise, Pattern::Brushed, Pattern::Wood];

    #[test]
    fn soft_patterns_have_no_seam() {
        for pattern in SOFT {
            let image = pattern.bake([[1.0; 3], [0.0; 3]]);
            let last = TILE_PIXELS - 1;
            let difference = |x0: u32, x1: u32| -> i32 {
                (0..TILE_PIXELS)
                    .map(|y| {
                        let value = |x| i32::from(image.get_pixel(x, y)[0]);
                        (value(x0) - value(x1)).abs()
                    })
                    .sum()
            };
            // Crossing the border must be no rougher than the roughest interior step.
            let inside = (0..last).map(|x| difference(x, x + 1)).max();
            assert!(
                difference(last, 0) <= inside.expect("columns"),
                "{pattern:?}"
            );
        }
    }

    #[test]
    fn colors_are_encoded_as_srgb() {
        let image = Pattern::Checker.bake([[0.5; 3], [0.0; 3]]);
        assert_eq!(image.get_pixel(10, 10).0, [188; 3]);
        assert_eq!(image.get_pixel(500, 10).0, [0; 3]);
        assert!((srgb_to_linear(linear_to_srgb(0.2)) - 0.2).abs() < 1e-5);
    }
}
