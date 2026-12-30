use std::f32::consts::PI;
use std::sync::Arc;

use c3d_core::math::{Length, Vec2, Vec3};
use c3d_texture::srgb_to_linear;
use image::RgbImage;

/// Look of a rendered surface.
#[derive(Debug, Clone)]
pub struct Surface {
    /// Linear RGB color; multiplies the texture.
    pub color: [f32; 3],
    /// 0 for plastic, wood, paint; 1 for bare metal.
    pub metallic: f32,
    /// 0 for mirror-like, 1 for matte.
    pub roughness: f32,
    /// Linear RGB light given off.
    pub emissive: [f32; 3],
    /// How much of the color covers what is behind: 1 for solid things, 0 for clear glass,
    /// which only shows reflections. Light passes straight through, without bending.
    pub opacity: f32,
    /// Repeating base color texture.
    pub texture: Option<Arc<TextureImage>>,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            color: [0.7; 3],
            metallic: 0.0,
            roughness: 0.6,
            emissive: [0.0; 3],
            opacity: 1.0,
            texture: None,
        }
    }
}

/// Texture decoded to linear colors, with smaller copies for distant surfaces.
#[derive(Debug, Clone)]
pub struct TextureImage {
    levels: Vec<Level>,
}

#[derive(Debug, Clone)]
struct Level {
    width: usize,
    height: usize,
    pixels: Vec<Vec3>,
}

impl TextureImage {
    /// Prepare an sRGB image. Empty images render white.
    pub fn new(image: &RgbImage) -> Self {
        let mut level = Level {
            width: image.width() as usize,
            height: image.height() as usize,
            pixels: image
                .pixels()
                .map(|p| Vec3::from(p.0.map(|c| srgb_to_linear(f32::from(c) / 255.0))))
                .collect(),
        };
        if level.pixels.is_empty() {
            level = Level {
                width: 1,
                height: 1,
                pixels: vec![Vec3::ONE],
            };
        }
        let mut levels = vec![level];
        while let Some(half) = levels.last().and_then(Level::halved) {
            levels.push(half);
        }
        Self { levels }
    }

    pub(crate) fn sample(&self, uv: Vec2, uv_area_per_pixel: f32) -> Vec3 {
        let base = &self.levels[0];
        let texels = uv_area_per_pixel * (base.width * base.height) as f32;
        let level = (texels.max(1.0).log2() * 0.5).round() as usize;
        self.levels[level.min(self.levels.len() - 1)].sample(uv)
    }
}

impl Level {
    fn halved(&self) -> Option<Self> {
        if self.width == 1 && self.height == 1 {
            return None;
        }
        let (width, height) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let mut sum = Vec3::ZERO;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (x * 2 + dx).min(self.width - 1);
                    let sy = (y * 2 + dy).min(self.height - 1);
                    sum += self.pixels[sy * self.width + sx];
                }
                pixels.push(sum * 0.25);
            }
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    fn sample(&self, uv: Vec2) -> Vec3 {
        let x = uv.x.rem_euclid(1.0) * self.width as f32 - 0.5;
        let y = uv.y.rem_euclid(1.0) * self.height as f32 - 0.5;
        let at = |dx: i64, dy: i64| {
            let ix = (x.floor() as i64 + dx).rem_euclid(self.width as i64) as usize;
            let iy = (y.floor() as i64 + dy).rem_euclid(self.height as i64) as usize;
            self.pixels[iy * self.width + ix]
        };
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let top = at(0, 0).lerp(at(1, 0), fx);
        top.lerp(at(0, 1).lerp(at(1, 1), fx), fy)
    }
}

/// Unit directions toward the lights.
pub(crate) struct Lights {
    pub key: Vec3,
    pub fill: Vec3,
}

/// Linear color leaving the surface toward the camera.
pub(crate) fn shade(
    surface: &Surface,
    normal: Vec3,
    to_eye: Vec3,
    uv: Vec2,
    uv_area_per_pixel: f32,
    lights: &Lights,
) -> Vec3 {
    let mut base = Vec3::from(surface.color);
    if let Some(texture) = &surface.texture {
        base *= texture.sample(uv, uv_area_per_pixel);
    }
    let roughness = surface.roughness.clamp(0.05, 1.0);
    let diffuse = base * (1.0 - surface.metallic);
    let mirror = Vec3::splat(0.04).lerp(base, surface.metallic);
    let facing = normal.dot(to_eye).max(1e-3);

    let ambient = 0.24 + 0.10 * normal.y;
    let mut color = diffuse * ambient;
    for (direction, strength) in [(lights.key, 0.72), (lights.fill, 0.18)] {
        let incoming = normal.dot(direction).max(0.0);
        color += diffuse * strength * incoming;
        color += mirror * highlight(normal, to_eye, direction, roughness) * strength * incoming;
    }

    // A simple studio: dark floor, bright sky, blurred by roughness.
    let reflected = normal * (2.0 * normal.dot(to_eye)) - to_eye;
    let blur = 0.08 + roughness;
    let t = ((reflected.y + blur) / (2.0 * blur)).clamp(0.0, 1.0);
    let studio = 0.12 + (0.85 - 0.12) * t * t * (3.0 - 2.0 * t);
    let grazing = (1.0 - facing).powi(5) * (1.0 - roughness) * 0.6;
    let fresnel = mirror + (Vec3::ONE - mirror) * grazing;
    color + fresnel * studio + Vec3::from(surface.emissive)
}

/// GGX microfacet highlight without the Fresnel factor.
fn highlight(normal: Vec3, to_eye: Vec3, to_light: Vec3, roughness: f32) -> f32 {
    let half = (to_eye + to_light).unit_or(Vec3::ZERO);
    let alpha = roughness * roughness;
    let a2 = alpha * alpha;
    let nh = normal.dot(half).max(0.0);
    let d = a2 / (PI * (nh * nh * (a2 - 1.0) + 1.0).powi(2));
    let k = alpha * 0.5;
    let visibility = |cos: f32| 1.0 / (cos * (1.0 - k) + k);
    let (nv, nl) = (normal.dot(to_eye).max(1e-3), normal.dot(to_light).max(1e-3));
    // Capped so that near-mirrors do not flicker between pixels.
    (d * visibility(nv) * visibility(nl) * 0.25 * PI).min(12.0)
}
