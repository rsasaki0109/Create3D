//! Photographic rendering: follows light as it bounces between surfaces.
//!
//! A path tracer with a fixed set of studio lights. Light is gathered on a [`Film`]
//! in rounds that can be computed anywhere and in any order, then added up.

use std::f32::consts::PI;

use c3d_core::math::{Length, Vec2, Vec3};
use c3d_core::parallel::parallel_map;
use c3d_texture::{linear_to_srgb, srgb_to_linear};
use image::{Rgb, RgbImage};

use crate::bvh::{Bvh, Ray};
use crate::sampler::Sampler;
use crate::surface::Surface;
use crate::{
    background, check_size, denoise, world_triangles, Camera, Framing, Instance, RenderError,
    Triangle, View,
};

const MAX_BOUNCES: usize = 5;
/// Brightest light accepted from one bounced path. Rare, extreme paths would
/// otherwise leave bright specks.
const MAX_INDIRECT: f32 = 6.0;
/// Most transparent surfaces one behind the other. Further ones let nothing through.
const MAX_LAYERS: usize = 24;
/// Samples of every pixel, before more are taken where that is needed.
const FIRST_ROUND: u32 = 16;
/// Noise worth more samples, as a share of the brightness that screens can show.
const VISIBLE: f32 = 0.03;
/// Pixels around a noisy one that also get more samples.
const SPREAD: usize = 2;
const FLOOR_COLOR: Vec3 = Vec3::splat(0.6);

/// Numbers stored per pixel on a [`Film`].
pub(crate) const CHANNELS: usize = 28;

/// A soft, round lamp, far away.
struct Lamp {
    direction: Vec3,
    /// Cosine of the angle at which it is dark, and at which it has full brightness.
    outer: f32,
    inner: f32,
    radiance: Vec3,
    /// How often it is picked.
    chance: f32,
}

/// Light arriving from far away: a pale room with three lamps.
pub(crate) struct Studio {
    /// Light of the room from the horizon, from above, and from below.
    room: [Vec3; 3],
    lamps: [Lamp; 3],
    /// Light on an open floor.
    floor_light: Vec3,
}

impl Studio {
    /// Lamps placed relative to the camera, so that every view is well lit.
    fn new(toward_camera: Vec3) -> Self {
        let flat = Vec3::new(toward_camera.x, 0.0, toward_camera.z);
        let front = flat.unit_or(Vec3::Z);
        let right = Vec3::Y.cross(front);
        let lamp = |x: f32, y: f32, z: f32, angle: f32, radiance: Vec3, chance: f32| Lamp {
            direction: (right * x + Vec3::Y * y + front * z).unit(),
            outer: angle.to_radians().cos(),
            inner: (angle * 0.75).to_radians().cos(),
            radiance,
            chance,
        };
        let room = [
            Vec3::new(0.34, 0.35, 0.37),
            Vec3::new(0.48, 0.50, 0.54),
            Vec3::splat(0.16),
        ];
        Self::with(
            room,
            [
                lamp(-0.62, 0.85, 0.5, 20.0, Vec3::new(8.2, 7.9, 7.4), 0.6),
                lamp(0.95, 0.35, 0.45, 26.0, Vec3::new(0.75, 0.85, 1.0), 0.2),
                lamp(0.35, 0.6, -0.9, 18.0, Vec3::new(3.2, 3.2, 3.3), 0.2),
            ],
        )
    }

    fn with(room: [Vec3; 3], lamps: [Lamp; 3]) -> Self {
        let mut studio = Self {
            room,
            lamps,
            floor_light: Vec3::ZERO,
        };
        // Adding up a fine grid is exact enough, and gives the same value every time.
        let (rings, sectors) = (256, 512);
        for ring in 0..rings {
            let y = ((ring as f32 + 0.5) / rings as f32).sqrt();
            let r = (1.0 - y * y).sqrt();
            for sector in 0..sectors {
                let a = (sector as f32 + 0.5) / sectors as f32 * 2.0 * PI;
                studio.floor_light += studio.radiance(Vec3::new(r * a.sin(), y, r * a.cos()));
            }
        }
        studio.floor_light /= (rings * sectors) as f32;
        studio
    }

    /// Light from a direction.
    pub(crate) fn radiance(&self, direction: Vec3) -> Vec3 {
        let y = direction.y;
        let [horizon, above, below] = self.room;
        let room = if y > 0.0 {
            horizon.lerp(above, y)
        } else {
            horizon.lerp(below, (-y * 3.0).min(1.0))
        };
        let lamps = self.lamps.iter().map(|lamp| {
            let t = (direction.dot(lamp.direction) - lamp.outer) / (lamp.inner - lamp.outer);
            let t = t.clamp(0.0, 1.0);
            lamp.radiance * (t * t * (3.0 - 2.0 * t))
        });
        room + lamps.sum::<Vec3>()
    }

    /// Pick a direction toward a lamp.
    fn sample(&self, [mut x, y]: [f32; 2]) -> Vec3 {
        let mut lamp = &self.lamps[0];
        for candidate in &self.lamps {
            lamp = candidate;
            if x < candidate.chance {
                break;
            }
            x -= candidate.chance;
        }
        let x = (x / lamp.chance).clamp(0.0, 1.0);
        let cos = 1.0 - x * (1.0 - lamp.outer);
        let sin = (1.0 - cos * cos).max(0.0).sqrt();
        let (right, up) = frame(lamp.direction);
        let a = y * 2.0 * PI;
        (right * (sin * a.cos()) + up * (sin * a.sin()) + lamp.direction * cos).unit()
    }

    /// How densely [`Studio::sample`] picks a direction.
    fn density(&self, direction: Vec3) -> f32 {
        self.lamps
            .iter()
            .filter(|lamp| direction.dot(lamp.direction) >= lamp.outer)
            .map(|lamp| lamp.chance / (2.0 * PI * (1.0 - lamp.outer)))
            .sum()
    }
}

/// Two directions at right angles to a normal and to each other.
fn frame(n: Vec3) -> (Vec3, Vec3) {
    n.any_orthonormal_pair()
}

/// Reflection at one point: a matte layer under a glossy one.
struct Material {
    normal: Vec3,
    mirror: Vec3,
    /// Squared roughness.
    alpha: f32,
    /// Chance to follow the glossy layer.
    glossy: f32,
}

/// Light reflected by each layer. The matte one is without its color.
#[derive(Clone, Copy)]
struct Reflected {
    matte: f32,
    glossy: Vec3,
}

impl Material {
    fn new(surface: &Surface, base: Vec3, normal: Vec3, to_eye: Vec3) -> Self {
        let mirror = Vec3::splat(0.04).lerp(base, surface.metallic);
        let matte = base * (1.0 - surface.metallic) * surface.opacity;
        let roughness = surface.roughness.clamp(0.04, 1.0);
        let shine = luminance(fresnel(mirror, normal.dot(to_eye).max(0.0)));
        let glossy = if surface.metallic >= 1.0 {
            1.0
        } else {
            (shine / (shine + luminance(matte))).clamp(0.2, 0.9)
        };
        Self {
            normal,
            mirror,
            alpha: roughness * roughness,
            glossy,
        }
    }

    /// Reflected share times the cosine, and the density of [`Material::sample`].
    fn evaluate(&self, to_eye: Vec3, to_light: Vec3) -> (Reflected, f32) {
        let n = self.normal;
        let (nv, nl) = (n.dot(to_eye).max(1e-4), n.dot(to_light));
        if nl <= 0.0 {
            return (
                Reflected {
                    matte: 0.0,
                    glossy: Vec3::ZERO,
                },
                0.0,
            );
        }
        let half = (to_eye + to_light).unit_or(n);
        let (nh, vh) = (n.dot(half).max(0.0), to_eye.dot(half).max(0.0));
        let a2 = self.alpha * self.alpha;
        let distribution = a2 / (PI * (nh * nh * (a2 - 1.0) + 1.0).powi(2)).max(1e-12);
        let hidden = |cos: f32| (a2 + (1.0 - a2) * cos * cos).sqrt();
        let (gv, gl) = (hidden(nv), hidden(nl));
        let shape = 0.5 / (nl * gv + nv * gl).max(1e-6);
        let f = fresnel(self.mirror, vh);
        let glossy = f * (distribution * shape * nl);
        let visible = distribution * 2.0 / (nv + gv) * 0.25;
        let density = self.glossy * visible + (1.0 - self.glossy) * nl / PI;
        let through = 1.0 - luminance(f);
        (
            Reflected {
                matte: nl / PI * through,
                glossy,
            },
            density,
        )
    }

    /// Pick a direction the light may have come from.
    fn sample(&self, to_eye: Vec3, layer: f32, [x, y]: [f32; 2]) -> Vec3 {
        let n = self.normal;
        let (right, up) = frame(n);
        let a = 2.0 * PI * y;
        if layer >= self.glossy {
            let r = x.sqrt();
            return (right * (r * a.cos()) + up * (r * a.sin()) + n * (1.0 - x).max(0.0).sqrt())
                .unit();
        }
        // Facets as seen from the eye (Dupuy and Benyoub, "Sampling Visible GGX
        // Normals with Spherical Caps", 2023).
        let local = Vec3::new(to_eye.dot(right), to_eye.dot(up), to_eye.dot(n).max(1e-4));
        let stretched = Vec3::new(local.x * self.alpha, local.y * self.alpha, local.z).unit();
        let z = (1.0 - x) * (1.0 + stretched.z) - stretched.z;
        let r = (1.0 - z * z).clamp(0.0, 1.0).sqrt();
        let cap = Vec3::new(r * a.cos(), r * a.sin(), z) + stretched;
        let half = Vec3::new(cap.x * self.alpha, cap.y * self.alpha, cap.z.max(1e-6)).unit();
        let half = right * half.x + up * half.y + n * half.z;
        (half * (2.0 * to_eye.dot(half)) - to_eye).unit()
    }
}

fn fresnel(mirror: Vec3, cos: f32) -> Vec3 {
    mirror + (Vec3::ONE - mirror) * (1.0 - cos).clamp(0.0, 1.0).powi(5)
}

pub(crate) fn luminance(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

/// What a ray found.
struct Spot<'a> {
    point: Vec3,
    /// Of the flat triangle, facing the ray.
    face: Vec3,
    /// Interpolated, facing the ray.
    normal: Vec3,
    base: Vec3,
    surface: &'a Surface,
    /// Share of the light from behind that passes, 0 for solid things.
    clear: f32,
}

impl Spot<'_> {
    /// Color of the matte layer.
    fn matte(&self) -> Vec3 {
        self.base * (1.0 - self.surface.metallic) * self.surface.opacity
    }
}

/// Something a path stopped at.
struct Stop<'a> {
    spot: Spot<'a>,
    /// Makes up for the paths that went through instead.
    weight: f32,
}

/// A scene ready to be photographed.
pub struct Stage {
    triangles: Vec<Triangle>,
    bvh: Bvh,
    studio: Studio,
    camera: Camera,
    /// Height of the floor, if there is one.
    floor: Option<f32>,
    floor_surface: Surface,
    /// Whether anything is transparent.
    glass: bool,
    size: u32,
    /// Distance that counts as touching.
    skin: f32,
}

/// Light collected by [`Stage::expose`], to be added up and developed.
#[derive(Debug, Clone, PartialEq)]
pub struct Film {
    size: u32,
    values: Vec<f32>,
}

impl Film {
    /// Add light from another round of the same picture.
    pub fn add(&mut self, other: &Film) {
        for (a, b) in self.values.iter_mut().zip(&other.values) {
            *a += b;
        }
    }

    /// The numbers on the film, for sending it between threads or machines.
    pub fn values(&self) -> &[f32] {
        &self.values
    }

    /// Rebuild a film from [`Film::values`]. `None` if the length does not match.
    pub fn from_values(size: u32, values: Vec<f32>) -> Option<Self> {
        let expected = size as usize * size as usize * CHANNELS;
        (values.len() == expected).then_some(Self { size, values })
    }
}

/// Sums over the samples of one pixel, in the order they are stored.
#[derive(Default, Clone, Copy)]
struct Exposure {
    samples: f32,
    /// Samples that hit an object, and the floor.
    object: f32,
    floor: f32,
    /// Light on the matte layer without its color, and its square.
    matte: Vec3,
    matte_squared: f32,
    /// Light from the glossy layer without the color of metals, and its square.
    glossy: Vec3,
    glossy_squared: f32,
    /// Light on the floor as a share of what an open floor gets.
    shade: Vec3,
    shade_squared: f32,
    base: Vec3,
    normal: Vec3,
    /// Distance from the camera.
    depth: f32,
    /// Color of metal, or white.
    tint: Vec3,
    /// Light given off.
    glow: Vec3,
}

impl Exposure {
    fn store(&self) -> [f32; CHANNELS] {
        let (m, g, s, b, n) = (self.matte, self.glossy, self.shade, self.base, self.normal);
        let (t, e) = (self.tint, self.glow);
        [
            self.samples,
            self.object,
            self.floor,
            m.x,
            m.y,
            m.z,
            self.matte_squared,
            g.x,
            g.y,
            g.z,
            self.glossy_squared,
            s.x,
            s.y,
            s.z,
            self.shade_squared,
            b.x,
            b.y,
            b.z,
            n.x,
            n.y,
            n.z,
            self.depth,
            t.x,
            t.y,
            t.z,
            e.x,
            e.y,
            e.z,
        ]
    }
}

/// Averages for one pixel of a [`Film`].
#[derive(Clone, Copy, Default)]
pub(crate) struct Developed {
    pub object: f32,
    pub floor: f32,
    pub matte: Vec3,
    pub glossy: Vec3,
    pub shade: Vec3,
    /// Uncertainty of the brightness of the three above.
    pub noise: [f32; 3],
    pub base: Vec3,
    pub normal: Vec3,
    /// The average normal, which gets shorter where surfaces meet or bend.
    pub mixed: Vec3,
    pub depth: f32,
    pub tint: Vec3,
    pub glow: Vec3,
}

impl Developed {
    /// Light from objects.
    fn light(&self) -> Vec3 {
        self.base * self.matte + self.tint * self.glossy + self.glow
    }
}

impl Film {
    pub(crate) fn develop(&self) -> Vec<Developed> {
        let pixels = self.values.chunks_exact(CHANNELS);
        pixels
            .map(|v| {
                let vec = |i: usize| Vec3::new(v[i], v[i + 1], v[i + 2]);
                let (samples, object, floor) = (v[0].max(1.0), v[1], v[2]);
                let (per_object, per_floor) = (1.0 / object.max(1.0), 1.0 / floor.max(1.0));
                let noise = |sum: Vec3, squared: f32, per: f32| {
                    let mean = luminance(sum) * per;
                    (squared * per - mean * mean).max(0.0) * per
                };
                let hits = object + floor;
                Developed {
                    object: object / samples,
                    floor: floor / samples,
                    matte: vec(3) * per_object,
                    glossy: vec(7) * per_object,
                    shade: vec(11) * per_floor,
                    noise: [
                        noise(vec(3), v[6], per_object),
                        noise(vec(7), v[10], per_object),
                        noise(vec(11), v[14], per_floor),
                    ],
                    base: vec(15) * per_object,
                    normal: vec(18).unit_or(Vec3::ZERO),
                    mixed: vec(18) / hits.max(1.0),
                    depth: v[21] / hits.max(1.0),
                    tint: vec(22) * per_object,
                    glow: vec(25) * per_object,
                }
            })
            .collect()
    }
}

impl Stage {
    /// Set up a picture to be exposed in rounds. With a `floor`, the scene stands on an
    /// endless surface that takes shadows and otherwise looks like the background.
    pub fn new(
        instances: &[Instance],
        view: View,
        framing: &Framing,
        size: u32,
        floor: bool,
    ) -> Result<Self, RenderError> {
        check_size(size)?;
        let camera = Camera::new(view, framing);
        let triangles = world_triangles(instances);
        Ok(Self::with_camera(triangles, camera, framing, floor, size))
    }

    pub(crate) fn with_camera(
        triangles: Vec<Triangle>,
        camera: Camera,
        framing: &Framing,
        floor: bool,
        size: u32,
    ) -> Self {
        let corners: Vec<[Vec3; 3]> = triangles.iter().map(|t| t.points).collect();
        let skin = framing.extent * 2e-5;
        // From below, a floor would hide everything.
        let floor = (floor && camera.eye.y > framing.lowest && camera.forward.y < 0.05)
            .then_some(framing.lowest - skin);
        Self {
            glass: triangles.iter().any(|t| t.surface.opacity < 1.0),
            triangles,
            bvh: Bvh::new(&corners),
            studio: Studio::new(-camera.forward),
            camera,
            floor,
            floor_surface: Surface {
                color: FLOOR_COLOR.to_array(),
                roughness: 1.0,
                ..Surface::default()
            },
            size,
            skin,
        }
    }

    /// Collect light for one round of samples. Rounds with different numbers add up.
    pub fn expose(&self, samples: std::ops::Range<u32>) -> Film {
        let rows: Vec<u32> = (0..self.size).collect();
        let rows = parallel_map(&rows, |y| {
            let pixels = (0..self.size).flat_map(|x| {
                let mut sum = Exposure::default();
                for index in samples.clone() {
                    let sampler = Sampler::new(index, y * self.size + x);
                    self.take(x, *y, sampler, &mut sum);
                }
                sum.store()
            });
            pixels.collect::<Vec<f32>>()
        });
        Film {
            size: self.size,
            values: rows.concat(),
        }
    }

    /// Collect light with up to `most` samples, and fewer where that is already smooth.
    pub fn expose_up_to(&self, most: u32) -> Film {
        let mut done = most.min(FIRST_ROUND);
        let mut film = self.expose(0..done);
        while done < most {
            let next = (done * 2).min(most);
            // The last round must be worth it.
            let next = if most - next < done { most } else { next };
            let noisy = self.noisy(&film);
            let rows: Vec<_> = film
                .values
                .chunks_exact(self.size as usize * CHANNELS)
                .enumerate()
                .collect();
            let rows = parallel_map(&rows, |(y, row)| {
                let mut row = row.to_vec();
                for (x, values) in row.chunks_exact_mut(CHANNELS).enumerate() {
                    let pixel = y * self.size as usize + x;
                    if !noisy[pixel] {
                        continue;
                    }
                    let mut sum = Exposure::default();
                    for index in done..next {
                        let sampler = Sampler::new(index, pixel as u32);
                        self.take(x as u32, *y as u32, sampler, &mut sum);
                    }
                    for (value, new) in values.iter_mut().zip(sum.store()) {
                        *value += new;
                    }
                }
                row
            });
            film.values = rows.concat();
            done = next;
        }
        film
    }

    /// Pixels that more light would change visibly, and those around them, as the denoiser
    /// takes from there.
    fn noisy(&self, film: &Film) -> Vec<bool> {
        let size = self.size as usize;
        let pixels = film.develop();
        let noisy: Vec<bool> = pixels
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let back =
                    luminance(background((i / size) as f32 / size as f32).map(srgb_to_linear));
                let brightness =
                    luminance(p.light()) * p.object + luminance(p.shade) * back * p.floor;
                let [matte, glossy, shade] = p.noise;
                let variance = matte * (luminance(p.base) * p.object).powi(2)
                    + glossy * (luminance(p.tint) * p.object).powi(2)
                    + shade * (back * p.floor).powi(2);
                // Screens show steps in the dark larger than bright ones.
                variance.sqrt() * 0.45 * brightness.max(0.02).powf(-0.55) > VISIBLE
            })
            .collect();
        let near = |i: usize| i.saturating_sub(SPREAD)..(i + SPREAD + 1).min(size);
        let wide: Vec<bool> = (0..noisy.len())
            .map(|i| near(i % size).any(|x| noisy[i - i % size + x]))
            .collect();
        (0..noisy.len())
            .map(|i| near(i / size).any(|y| wide[y * size + i % size]))
            .collect()
    }

    /// Light from the room in a direction, for comparing with other renderers.
    pub fn room_light(&self, direction: Vec3) -> Vec3 {
        self.studio.radiance(direction)
    }

    /// Position of the camera, then its right, up, and forward directions.
    pub fn camera_axes(&self) -> [Vec3; 4] {
        let camera = &self.camera;
        [camera.eye, camera.right, camera.up, camera.forward]
    }

    /// Half the width of the picture: per unit of distance, or in meters if parallel.
    pub fn camera_half_width(&self) -> f32 {
        self.camera.half
    }

    /// Turn a film into a picture.
    pub fn develop(&self, film: &Film) -> RgbImage {
        self.print(film, false)
    }

    /// Like [`Stage::develop`], but sooner and with coarser edges and shadows, to show
    /// while more light is collected.
    pub fn preview(&self, film: &Film) -> RgbImage {
        self.print(film, true)
    }

    fn print(&self, film: &Film, quick: bool) -> RgbImage {
        let mut pixels = film.develop();
        denoise::denoise(&mut pixels, self.size as usize, quick);
        let rows = (0..self.size).map(|y| background(y as f32 / self.size as f32));
        let rows: Vec<_> = rows
            .map(|c| Vec3::from(c.to_array().map(srgb_to_linear)))
            .collect();
        RgbImage::from_fn(self.size, self.size, |x, y| {
            let p = &pixels[(y * self.size + x) as usize];
            let back = rows[y as usize];
            let object = tone(p.light());
            let open = (1.0 - p.object - p.floor).max(0.0);
            let light = object * p.object + back * (p.shade * p.floor + open);
            Rgb(light
                .to_array()
                .map(|v| (linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8))
        })
    }

    /// Unprocessed light and coverage by objects, for comparing with other renderers.
    pub fn light(&self, film: &Film, denoised: bool) -> Vec<[f32; 4]> {
        let mut pixels = film.develop();
        if denoised {
            denoise::denoise(&mut pixels, self.size as usize, false);
        }
        let light = pixels.iter().map(|p| {
            let c = p.light();
            [c.x, c.y, c.z, p.object]
        });
        light.collect()
    }

    fn find(&self, ray: Ray) -> Option<(f32, Spot<'_>)> {
        let hit = self.bvh.closest(ray, f32::INFINITY);
        let limit = hit.map_or(f32::INFINITY, |hit| hit.distance);
        if let Some(floor) = self.floor {
            let distance = (floor - ray.origin.y) / ray.direction.y;
            if distance > 0.0 && distance < limit {
                let spot = Spot {
                    point: ray.origin + ray.direction * distance,
                    face: Vec3::Y,
                    normal: Vec3::Y,
                    base: FLOOR_COLOR,
                    surface: &self.floor_surface,
                    clear: 0.0,
                };
                return Some((distance, spot));
            }
        }
        let hit = hit?;
        let triangle = &self.triangles[hit.id as usize];
        let weights = [1.0 - hit.u - hit.v, hit.u, hit.v];
        let blend = |v: [Vec3; 3]| v[0] * weights[0] + v[1] * weights[1] + v[2] * weights[2];
        let [a, b, c] = triangle.points;
        let mut face = (b - a).cross(c - a).unit_or(Vec3::Y);
        let mut normal = blend(triangle.normals).unit_or(face);
        let back = face.dot(ray.direction) > 0.0;
        if back {
            face = -face;
        }
        if normal.dot(face) < 0.0 {
            normal = -normal;
        }
        let toward = -ray.direction;
        if normal.dot(toward) < 0.02 {
            // Seen from behind only because of smoothing.
            normal = (normal + toward * (0.02 - normal.dot(toward))).unit();
        }
        let surface = &*triangle.surface;
        let mut base = Vec3::from(surface.color);
        if let Some(texture) = &surface.texture {
            let [a, b, c] = triangle.uvs;
            let uv: Vec2 = a * weights[0] + b * weights[1] + c * weights[2];
            base *= texture.sample(uv, 0.0);
        }
        // Glass counts where light enters it and not again where it leaves.
        let clear = if surface.opacity >= 1.0 {
            0.0
        } else if back {
            1.0
        } else {
            let mirror = Vec3::splat(0.04).lerp(base, surface.metallic);
            let shine = luminance(fresnel(mirror, normal.dot(toward)));
            (1.0 - surface.opacity) * (1.0 - shine)
        };
        let spot = Spot {
            point: blend(triangle.points),
            face,
            normal,
            base,
            surface,
            clear,
        };
        Some((hit.distance, spot))
    }

    /// The same ray from just behind a spot.
    fn past(&self, spot: &Spot<'_>, ray: Ray) -> Ray {
        Ray {
            origin: spot.point + ray.direction * self.skin,
            direction: ray.direction,
        }
    }

    /// What a path runs into. Transparent things stop as many paths as light.
    fn stop(&self, mut ray: Ray, sampler: &mut Sampler) -> Option<Stop<'_>> {
        for _ in 0..MAX_LAYERS {
            let (_, spot) = self.find(ray)?;
            if spot.clear == 0.0 {
                return Some(Stop { spot, weight: 1.0 });
            }
            if spot.clear < 1.0 && sampler.pair()[0] >= spot.clear {
                let weight = 1.0 / (1.0 - spot.clear);
                return Some(Stop { spot, weight });
            }
            ray = self.past(&spot, ray);
        }
        self.find(ray).map(|(_, spot)| Stop { spot, weight: 1.0 })
    }

    /// Share of the light that comes through from far away.
    fn open(&self, mut ray: Ray) -> f32 {
        // Whatever goes down ends at the floor.
        if self.floor.is_some() && ray.direction.y < 0.0 {
            return 0.0;
        }
        if !self.glass {
            return f32::from(u8::from(!self.bvh.blocked(ray, f32::INFINITY)));
        }
        let mut share = 1.0;
        for _ in 0..MAX_LAYERS {
            let Some((_, spot)) = self.find(ray) else {
                return share;
            };
            share *= spot.clear;
            if share == 0.0 {
                break;
            }
            ray = self.past(&spot, ray);
        }
        0.0
    }

    /// Follow one path of light backwards from the camera.
    fn take(&self, x: u32, y: u32, mut sampler: Sampler, sum: &mut Exposure) {
        sum.samples += 1.0;
        let [dx, dy] = sampler.pair();
        let size = self.size as f32;
        let ray = self
            .camera
            .ray((x as f32 + dx) / size, (y as f32 + dy) / size);
        let Some((distance, spot)) = self.find(ray) else {
            return;
        };
        if spot.clear > 0.0 {
            return self.take_through(y, ray, (distance, spot), sampler, sum);
        }
        sum.depth += distance;
        sum.normal += spot.normal;
        if std::ptr::eq(spot.surface, &self.floor_surface) {
            let shade = self.floor_shade(&spot, &mut sampler);
            sum.floor += 1.0;
            sum.shade += shade;
            sum.shade_squared += luminance(shade).powi(2);
            return;
        }
        let (matte, glossy) = self.light_at(&spot, -ray.direction, &mut sampler, 0);
        // Colors are kept apart from light, so that the denoiser cannot blur them.
        let tint = Vec3::ONE.lerp(spot.base, spot.surface.metallic);
        let tint = tint.max(Vec3::splat(0.01));
        let glossy = glossy / tint;
        sum.tint += tint;
        sum.glow += Vec3::from(spot.surface.emissive);
        sum.object += 1.0;
        sum.base += spot.matte();
        sum.matte += matte;
        sum.matte_squared += luminance(matte).powi(2);
        sum.glossy += glossy;
        sum.glossy_squared += luminance(glossy).powi(2);
    }

    /// [`Stage::take`] where the first thing is transparent. Every layer is lit, so that
    /// there is no noise from choosing one.
    fn take_through(
        &self,
        row: u32,
        ray: Ray,
        first: (f32, Spot<'_>),
        mut sampler: Sampler,
        sum: &mut Exposure,
    ) {
        let back = background(row as f32 / self.size as f32);
        let back = Vec3::from(back.to_array().map(srgb_to_linear));
        let (mut base, mut matte, mut glossy) = (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
        let (mut depth, mut normal) = (0.0, Vec3::ZERO);
        // Share of the light from the next layer that reaches the camera.
        let mut share = 1.0;
        let mut travelled = 0.0;
        let mut next = Some(first);
        let mut last = None;
        for layer in 0..=MAX_LAYERS {
            let Some((distance, spot)) = next else {
                break;
            };
            travelled += distance;
            let clear = if layer == MAX_LAYERS { 0.0 } else { spot.clear };
            if clear < 1.0 {
                let own = share * (1.0 - clear);
                depth += travelled * own;
                normal += spot.normal * own;
                last = Some((travelled, spot.normal));
                if std::ptr::eq(spot.surface, &self.floor_surface) {
                    let shade = self.floor_shade(&spot, &mut sampler).max(Vec3::ZERO);
                    base += untone(back) * share;
                    matte += untone(back * shade) * share;
                } else {
                    let light = self.light_at(&spot, -ray.direction, &mut sampler, 0);
                    base += spot.matte() * share;
                    matte += spot.matte() * light.0 * share;
                    glossy += light.1 * share;
                    sum.glow += Vec3::from(spot.surface.emissive) * share;
                }
            }
            share *= clear;
            if share < 1e-3 {
                share = 0.0;
                break;
            }
            next = self.find(self.past(&spot, ray));
        }
        if share > 0.0 {
            base += untone(back) * share;
            matte += untone(back) * share;
            let Some((distance, facing)) = last else {
                // Only backs, which cannot be seen, in front of nothing.
                return;
            };
            depth += distance * share;
            normal += facing * share;
        }
        // As for solid things, colors are kept apart from light.
        let base = base.max(Vec3::splat(0.01));
        let matte = matte / base;
        sum.depth += depth;
        sum.normal += normal;
        sum.object += 1.0;
        sum.tint += Vec3::ONE;
        sum.base += base;
        sum.matte += matte;
        sum.matte_squared += luminance(matte).powi(2);
        sum.glossy += glossy;
        sum.glossy_squared += luminance(glossy).powi(2);
    }

    /// Light on the floor as a share of what it gets without anything on it.
    ///
    /// Only what objects take away or add is estimated, so the open floor is free of
    /// noise and matches the background exactly.
    fn floor_shade(&self, spot: &Spot<'_>, sampler: &mut Sampler) -> Vec3 {
        let [pick, _] = sampler.pair();
        let random = sampler.pair();
        // One direction from either strategy, weighted by both.
        let direction = if pick < 0.5 {
            self.studio.sample(random)
        } else {
            let r = random[0].sqrt();
            let a = random[1] * 2.0 * PI;
            Vec3::new(r * a.cos(), (1.0 - random[0]).max(0.0).sqrt(), r * a.sin())
        };
        if direction.y <= 0.0 {
            return Vec3::ONE;
        }
        let density = 0.5 * self.studio.density(direction) + 0.5 * direction.y / PI;
        let ray = Ray {
            origin: spot.point + spot.face * self.skin,
            direction,
        };
        let Some(hit) = self.stop(ray, sampler) else {
            return Vec3::ONE;
        };
        let missing = self.studio.radiance(direction) - self.arriving(&hit, -direction, sampler, 1);
        let weight = direction.y / PI / density;
        (Vec3::ONE - missing * weight / self.studio.floor_light).max(Vec3::splat(-4.0))
    }

    /// Light sent out from where a path stopped.
    fn arriving(&self, stop: &Stop<'_>, to_eye: Vec3, sampler: &mut Sampler, depth: usize) -> Vec3 {
        let Stop { spot, weight } = stop;
        let (matte, glossy) = self.light_at(spot, to_eye, sampler, depth);
        let light = spot.matte() * matte + glossy + Vec3::from(spot.surface.emissive);
        (light * *weight).min(Vec3::splat(MAX_INDIRECT))
    }

    /// Light reflected toward the eye by the matte layer, without its color, and by
    /// the glossy one.
    fn light_at(
        &self,
        spot: &Spot<'_>,
        to_eye: Vec3,
        sampler: &mut Sampler,
        depth: usize,
    ) -> (Vec3, Vec3) {
        let material = Material::new(spot.surface, spot.base, spot.normal, to_eye);
        let origin = spot.point + spot.face * self.skin;
        let (mut matte, mut glossy) = (Vec3::ZERO, Vec3::ZERO);

        // Straight from a lamp.
        let direction = self.studio.sample(sampler.pair());
        if direction.dot(spot.face) > 0.0 {
            let (reflected, density) = material.evaluate(to_eye, direction);
            let lamp = self.studio.density(direction);
            let open = if density > 0.0 {
                self.open(Ray { origin, direction })
            } else {
                0.0
            };
            if open > 0.0 {
                // Both strategies can find this light; share the credit.
                let light = self.studio.radiance(direction) * open / (lamp + density);
                matte += light * reflected.matte;
                glossy += light * reflected.glossy;
            }
        }

        // From wherever the surface reflects most.
        let [layer, _] = sampler.pair();
        let direction = material.sample(to_eye, layer, sampler.pair());
        if direction.dot(spot.face) > 0.0 {
            let (reflected, density) = material.evaluate(to_eye, direction);
            if density > 0.0 {
                let light = match self.stop(Ray { origin, direction }, sampler) {
                    None => {
                        let lamp = self.studio.density(direction);
                        self.studio.radiance(direction) / (lamp + density)
                    }
                    Some(_) if depth + 1 >= MAX_BOUNCES => Vec3::ZERO,
                    Some(next) => self.arriving(&next, -direction, sampler, depth + 1) / density,
                };
                matte += light * reflected.matte;
                glossy += light * reflected.glossy;
            }
        }
        (matte, glossy)
    }
}

/// Fit light into what a screen can show: unchanged up to a point, then bending off.
fn tone(light: Vec3) -> Vec3 {
    let bend = 0.7;
    Vec3::from(light.max(Vec3::ZERO).to_array().map(|v| {
        if v <= bend {
            v
        } else {
            1.0 - (1.0 - bend) * (-(v - bend) / (1.0 - bend)).exp()
        }
    }))
}

/// The light that [`tone`] turns into a color.
fn untone(color: Vec3) -> Vec3 {
    let bend = 0.7;
    Vec3::from(color.to_array().map(|v| {
        if v <= bend {
            v
        } else {
            bend - (1.0 - bend) * (1.0 - (v - bend) / (1.0 - bend)).max(1e-3).ln()
        }
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use c3d_asset_mesh::MeshAssetData;
    use c3d_core::math::Mat4;

    use super::*;

    fn sphere(center: Vec3, radius: f32, surface: Surface) -> Instance {
        let (rings, sectors) = (48u32, 96u32);
        let mut mesh = MeshAssetData::default();
        for ring in 0..=rings {
            let (sin, cos) = (ring as f32 / rings as f32 * PI).sin_cos();
            for sector in 0..=sectors {
                let a = sector as f32 / sectors as f32 * 2.0 * PI;
                let normal = [sin * a.sin(), cos, sin * a.cos()];
                mesh.positions.push(normal);
                mesh.normals.push(normal);
            }
        }
        for ring in 0..rings {
            for sector in 0..sectors {
                let a = ring * (sectors + 1) + sector;
                let b = a + sectors + 1;
                mesh.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        Instance {
            mesh: Arc::new(mesh),
            transform: Mat4::from_translation(center) * Mat4::from_scale(Vec3::splat(radius)),
            surface: Arc::new(surface),
        }
    }

    fn stage(instances: &[Instance], floor: bool, size: u32) -> Stage {
        let framing = Framing::new(&[instances], None).expect("framing");
        let view = View::parse("iso").expect("view");
        Stage::new(instances, view, &framing, size, floor).expect("stage")
    }

    /// In a room that is equally bright everywhere, something that swallows no light
    /// cannot be seen.
    #[test]
    fn white_things_neither_lose_nor_gain_light() {
        for (metallic, roughness) in [(0.0, 1.0), (0.0, 0.2), (1.0, 0.05), (1.0, 0.3)] {
            let surface = Surface {
                color: [1.0; 3],
                metallic,
                roughness,
                ..Surface::default()
            };
            let mut stage = stage(&[sphere(Vec3::ZERO, 1.0, surface)], false, 24);
            let dark = |x: f32| Lamp {
                direction: Vec3::new(x, 1.0, 0.0).normalize(),
                outer: 0.9,
                inner: 0.95,
                radiance: Vec3::ZERO,
                chance: 1.0 / 3.0,
            };
            stage.studio = Studio::with([Vec3::ONE; 3], [dark(-2.0), dark(0.0), dark(2.0)]);
            let light = stage.light(&stage.expose(0..256), false);
            let inside: Vec<f32> = light.iter().filter(|p| p[3] > 0.99).map(|p| p[1]).collect();
            let mean = inside.iter().sum::<f32>() / inside.len() as f32;
            assert!(
                (0.95..=1.02).contains(&mean),
                "metallic {metallic} roughness {roughness}: {mean}"
            );
        }
    }

    fn glass(color: [f32; 3], opacity: f32) -> Surface {
        Surface {
            color,
            opacity,
            roughness: 0.2,
            ..Surface::default()
        }
    }

    /// The same for a white ball inside white glass, seen through it.
    #[test]
    fn white_glass_neither_loses_nor_gains_light() {
        let white = Surface {
            color: [1.0; 3],
            roughness: 1.0,
            ..Surface::default()
        };
        for opacity in [0.0, 0.4] {
            let scene = [
                sphere(Vec3::ZERO, 1.0, glass([1.0; 3], opacity)),
                sphere(Vec3::ZERO, 0.8, white.clone()),
            ];
            let mut stage = stage(&scene, false, 24);
            let dark = |x: f32| Lamp {
                direction: Vec3::new(x, 1.0, 0.0).normalize(),
                outer: 0.9,
                inner: 0.95,
                radiance: Vec3::ZERO,
                chance: 1.0 / 3.0,
            };
            stage.studio = Studio::with([Vec3::ONE; 3], [dark(-2.0), dark(0.0), dark(2.0)]);
            let light = stage.light(&stage.expose(0..256), false);
            let middle: Vec<f32> = (8..16)
                .flat_map(|y| (8..16).map(move |x| y * 24 + x))
                .map(|i: usize| light[i][1])
                .collect();
            let mean = middle.iter().sum::<f32>() / middle.len() as f32;
            assert!((0.94..=1.02).contains(&mean), "opacity {opacity}: {mean}");
        }
    }

    #[test]
    fn glass_shows_what_is_behind_and_hardly_darkens_the_floor() {
        let size = 64;
        let picture = |surface: Surface, floor: bool| {
            let stage = stage(&[sphere(Vec3::ZERO, 1.0, surface)], floor, size);
            let film = stage.expose(0..32);
            let shades = film.develop();
            let floor = shades.iter().filter(|p| p.floor > 0.99);
            let darkest = floor.map(|p| p.shade.x).fold(1.0, f32::min);
            (stage.develop(&film), darkest)
        };
        let middle = |image: &RgbImage| image.get_pixel(size / 2, size / 2).0.map(f32::from);
        let back = background(0.5) * 255.0;
        // Nothing but a weak reflection covers the background.
        let clear = middle(&picture(glass([0.0; 3], 0.0), false).0);
        assert!((clear[0] - back.x).abs() < 12.0, "{clear:?} {back}");
        let red = middle(&picture(glass([0.8, 0.0, 0.0], 0.5), false).0);
        assert!(red[0] > red[1] + 25.0 && red[1] > 60.0, "{red:?}");
        let shadow = |opacity| picture(glass([0.5; 3], opacity), true).1;
        let (light, half, dark) = (shadow(0.0), shadow(0.5), shadow(1.0));
        assert!(
            light > half + 0.1 && half > dark + 0.1,
            "{light} {half} {dark}"
        );
    }

    #[test]
    fn rounds_add_up_to_one_long_exposure() {
        let stage = stage(&[sphere(Vec3::ZERO, 1.0, Surface::default())], true, 16);
        let mut sum = stage.expose(0..3);
        let rest = stage.expose(3..8);
        sum.add(&Film::from_values(16, rest.values().to_vec()).expect("film"));
        let whole = stage.expose(0..8);
        for (a, b) in sum.values().iter().zip(whole.values()) {
            assert!((a - b).abs() <= 1e-3 * b.abs().max(1.0), "{a} {b}");
        }
        assert!(Film::from_values(16, vec![0.0; 5]).is_none());
    }

    #[test]
    fn light_is_only_collected_where_it_shows() {
        let glossy = Surface {
            metallic: 1.0,
            roughness: 0.3,
            ..Surface::default()
        };
        let scene = [
            sphere(Vec3::ZERO, 1.0, Surface::default()),
            sphere(Vec3::new(1.6, 0.3, 0.8), 0.6, glossy),
        ];
        let stage = stage(&scene, true, 96);
        let (first, most) = (stage.expose(0..FIRST_ROUND), stage.expose(0..128));
        let film = stage.expose_up_to(128);
        let same = |other: &Film| {
            let pixels = film.values.chunks_exact(CHANNELS);
            let equal = |(a, b): (&[f32], &[f32])| {
                let close = |(a, b): (&f32, &f32)| (a - b).abs() <= 1e-3 * b.abs().max(1.0);
                a.iter().zip(b).all(close)
            };
            let equal = pixels
                .zip(other.values.chunks_exact(CHANNELS))
                .filter(|p| equal(*p));
            equal.count()
        };
        let (short, long) = (same(&first), same(&most));
        assert!(short > 96 * 96 / 10, "{short}");
        assert!(long > 0, "{long}");

        let truth = stage.develop(&stage.expose(1000..2024));
        let error = |film: &Film| {
            let image = stage.develop(film);
            let pairs = image.as_raw().iter().zip(truth.as_raw());
            pairs
                .map(|(a, b)| (f32::from(*a) - f32::from(*b)).powi(2))
                .sum::<f32>()
        };
        let (all, some, few) = (error(&most), error(&film), error(&first));
        assert!(some < all + (few - all) * 0.5, "{all} {some} {few}");

        // Few samples are taken everywhere.
        assert_eq!(stage.expose_up_to(8).values, stage.expose(0..8).values);
    }

    #[test]
    fn open_floor_is_the_background_and_shadows_are_darker() {
        let scene = [
            sphere(Vec3::ZERO, 1.0, Surface::default()),
            // Far aside, to make room for the open floor.
            sphere(Vec3::new(-14.0, -0.9, 0.0), 0.1, Surface::default()),
        ];
        let size = 96;
        let stage = stage(&scene, true, size);
        let film = stage.expose(0..32);
        let image = stage.develop(&film);
        let shade: Vec<f32> = film.develop().iter().map(|p| p.shade.x).collect();
        let darkest = film
            .develop()
            .iter()
            .filter(|p| p.floor > 0.99)
            .map(|p| p.shade.x)
            .fold(1.0, f32::min);
        assert!(darkest < 0.6, "{darkest}");
        // A corner sees nothing of the spheres.
        let corner = ((size - 2) * size + 1) as usize;
        assert!((shade[corner] - 1.0).abs() < 0.02, "{}", shade[corner]);
        let back = background((size - 2) as f32 / size as f32) * 255.0;
        let pixel = image.get_pixel(1, size - 2).0;
        assert!(
            (f32::from(pixel[1]) - back.y).abs() < 4.0,
            "{pixel:?} {back}"
        );
    }

    #[test]
    fn denoising_comes_closer_to_the_truth() {
        let scene = [
            sphere(Vec3::ZERO, 1.0, Surface::default()),
            sphere(
                Vec3::new(1.6, 0.3, 0.8),
                0.6,
                Surface {
                    metallic: 1.0,
                    roughness: 0.2,
                    ..Surface::default()
                },
            ),
        ];
        let stage = stage(&scene, true, 96);
        let truth = stage.light(&stage.expose(1000..2024), false);
        let film = stage.expose(0..8);
        let error = |denoised| {
            let light = stage.light(&film, denoised);
            let pairs = light.iter().zip(&truth).filter(|(_, t)| t[3] > 0.99);
            pairs.map(|(a, b)| (a[1] - b[1]).powi(2)).sum::<f32>()
        };
        let (grainy, smooth) = (error(false), error(true));
        assert!(smooth < grainy * 0.5, "{smooth} {grainy}");
    }

    #[test]
    fn denoising_smooths_shadows_on_the_floor() {
        let ball = sphere(Vec3::ZERO, 0.5, Surface::default());
        let stage = stage(&[ball], true, 96);
        let develop = |film: Film, denoised: bool| {
            let mut pixels = film.develop();
            if denoised {
                denoise::denoise(&mut pixels, 96, false);
            }
            pixels
        };
        let truth = develop(stage.expose(1000..3048), false);
        let error = |denoised| {
            let pixels = develop(stage.expose(0..8), denoised);
            let floor = pixels.iter().zip(&truth).filter(|(_, t)| t.floor > 0.99);
            floor
                .map(|(p, t)| (p.shade.y - t.shade.y).powi(2))
                .sum::<f32>()
        };
        let (grainy, smooth) = (error(false), error(true));
        assert!(smooth < grainy * 0.06, "{smooth} {grainy}");
    }

    #[test]
    fn denoising_improves_edges_and_does_no_harm_with_many_samples() {
        let ball = |x: f32, y: f32| {
            let center = Vec3::new(x, y, (x * 7.0 + y * 3.0).sin() * 0.3);
            sphere(center, 0.3, Surface::default())
        };
        let scene: Vec<_> = (0..25)
            .map(|i| ball((i % 5) as f32 * 0.5, (i / 5) as f32 * 0.5))
            .collect();
        let stage = stage(&scene, false, 96);
        let film = stage.expose(1000..3048);
        let (truth, shown) = (stage.light(&film, false), film.develop());
        for (samples, most) in [(16, 0.5), (128, 0.9)] {
            let film = stage.expose(0..samples);
            let error = |denoised| {
                let light = stage.light(&film, denoised);
                let edges = (0..light.len())
                    .filter(|&i| shown[i].object > 0.99 && shown[i].mixed.length() < 0.99);
                edges
                    .map(|i| (light[i][1] - truth[i][1]).powi(2))
                    .sum::<f32>()
            };
            let (grainy, smooth) = (error(false), error(true));
            assert!(smooth < grainy * most, "{samples}: {smooth} {grainy}");
        }
    }
}
