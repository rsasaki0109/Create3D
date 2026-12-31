//! Software renderer.
//!
//! Produces PNG images without a GPU, window, or display server, so
//! agents and CI can look at a scene anywhere the process runs.

#![warn(missing_docs)]

mod bvh;
mod denoise;
mod sampler;
mod studio;
mod surface;

use std::sync::Arc;

use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::{Mat4, Vec2, Vec3};
use c3d_core::parallel::parallel_map;
use c3d_texture::linear_to_srgb;
use image::{Rgb, RgbImage};
use thiserror::Error;

pub use studio::{Film, Stage};
use surface::{shade, Lights};
pub use surface::{Surface, TextureImage};

/// Largest accepted size of one view, in pixels.
pub const MAX_VIEW_SIZE: u32 = 2048;
/// Most samples per pixel.
pub const MAX_SAMPLES: u32 = 4096;
const SAMPLES: u32 = 2;
const BACKGROUND_TOP: Vec3 = Vec3::new(0.93, 0.94, 0.96);
const BACKGROUND_BOTTOM: Vec3 = Vec3::new(0.78, 0.80, 0.84);
const GAP: u32 = 4;
/// In degrees, across the whole picture.
const FIELD_OF_VIEW: f32 = 30.0;

/// Rendering failure.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RenderError {
    /// Nothing to frame.
    #[error("the scene has no mesh triangles to render")]
    Empty,
    /// Unusable request.
    #[error("{0}")]
    Invalid(String),
    /// PNG encoding failure.
    #[error("png encoding failed: {0}")]
    Encode(String),
}

/// One mesh placed in the world.
#[derive(Debug, Clone)]
pub struct Instance {
    /// Geometry.
    pub mesh: Arc<MeshAssetData>,
    /// Local-to-world transform.
    pub transform: Mat4,
    /// Look of the surface.
    pub surface: Arc<Surface>,
}

/// Camera direction. The camera always frames the whole scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum View {
    /// Perspective from a direction, given as degrees around +Y (0 looks from +Z,
    /// 90 from +X) and degrees above the horizon.
    Orbit {
        /// Degrees around the vertical axis.
        azimuth: f32,
        /// Degrees above the horizon.
        elevation: f32,
    },
    /// Orthographic along an axis; use for comparing proportions.
    Axis {
        /// Unit vector from the scene toward the camera.
        from: Vec3,
        /// Screen up.
        up: Vec3,
    },
}

impl View {
    /// Names accepted by [`View::parse`].
    pub const NAMES: [&'static str; 8] = [
        "iso", "iso_back", "front", "back", "right", "left", "top", "bottom",
    ];

    /// Look up a named view, or `orbit:<azimuth>:<elevation>` in degrees.
    pub fn parse(name: &str) -> Option<Self> {
        let axis = |from, up| Some(View::Axis { from, up });
        match name {
            "iso" => Some(View::Orbit {
                azimuth: 35.0,
                elevation: 28.0,
            }),
            "iso_back" => Some(View::Orbit {
                azimuth: 215.0,
                elevation: 28.0,
            }),
            "front" => axis(Vec3::Z, Vec3::Y),
            "back" => axis(Vec3::NEG_Z, Vec3::Y),
            "right" => axis(Vec3::X, Vec3::Y),
            "left" => axis(Vec3::NEG_X, Vec3::Y),
            "top" => axis(Vec3::Y, Vec3::NEG_Z),
            "bottom" => axis(Vec3::NEG_Y, Vec3::Z),
            // `orbit:<azimuth>:<elevation>` in degrees.
            _ => {
                let (azimuth, elevation) = name.strip_prefix("orbit:")?.split_once(':')?;
                let angle = |text: &str| text.parse::<f32>().ok().filter(|v| v.is_finite());
                Some(View::Orbit {
                    azimuth: angle(azimuth)?,
                    elevation: angle(elevation)?,
                })
            }
        }
    }
}

/// Sphere that a render is framed on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Focus {
    /// Center in world coordinates.
    pub center: Vec3,
    /// Everything within this distance of the center is in frame.
    pub radius: f32,
}

/// How a picture is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Look {
    /// Instant and matter-of-fact: outlines, no shadows, and back faces in magenta,
    /// which reveal holes and inside-out meshes.
    #[default]
    Draft,
    /// Photographic: soft shadows, reflections, and light bouncing between surfaces.
    Studio {
        /// Light paths per pixel. More take longer and leave less for the denoiser
        /// to guess.
        samples: u32,
        /// Stand the scene on a floor that takes its shadow.
        floor: bool,
    },
}

struct Triangle {
    points: [Vec3; 3],
    normals: [Vec3; 3],
    uvs: [Vec2; 3],
    surface: Arc<Surface>,
}

/// Most tiles in one image.
pub const MAX_TILES: usize = 16;

/// Render views left to right, top to bottom, into one PNG. `size` is per view.
///
/// Without a `focus`, the whole scene is framed.
pub fn render_png(
    instances: &[Instance],
    views: &[View],
    size: u32,
    focus: Option<Focus>,
    look: Look,
) -> Result<Vec<u8>, RenderError> {
    render_sheet(&[instances], views, size, focus, look)
}

/// Render several states of a scene into one PNG, all framed alike.
///
/// States run left to right. With several views, each view gets a row.
pub fn render_sheet<S: AsRef<[Instance]> + Sync>(
    states: &[S],
    views: &[View],
    size: u32,
    focus: Option<Focus>,
    look: Look,
) -> Result<Vec<u8>, RenderError> {
    let count = states.len() * views.len();
    if count == 0 || count > MAX_TILES {
        return Err(RenderError::Invalid(format!(
            "expected 1 to {MAX_TILES} tiles, got {count}"
        )));
    }
    check_size(size)?;
    let columns = if states.len() > 1 && views.len() > 1 {
        states.len()
    } else {
        (1..=4).find(|c| c * c >= count).unwrap_or(4)
    } as u32;
    let rows = (count as u32).div_ceil(columns);
    let (width, height) = (
        columns * size + (columns - 1) * GAP,
        rows * size + (rows - 1) * GAP,
    );
    if u64::from(width) * u64::from(height) > 4096 * 4096 {
        return Err(RenderError::Invalid(
            "image would exceed 16 megapixels; use fewer views or a smaller size".into(),
        ));
    }
    let framings = Framing::fitted(states, focus, views, look)?;
    let views: Vec<(View, Framing)> = views.iter().copied().zip(framings).collect();
    check_look(look)?;
    let by_state = each(states, look, |state| {
        each(&views, look, |(view, framing)| {
            render_view(world_triangles(state.as_ref()), *view, framing, size, look)
        })
    });

    let mut image = RgbImage::from_pixel(width, height, Rgb([90, 94, 102]));
    for (state, tiles) in by_state.iter().enumerate() {
        for (view, tile) in tiles.iter().enumerate() {
            let i = (view * states.len() + state) as u32;
            let (column, row) = (i % columns, i / columns);
            image::imageops::replace(
                &mut image,
                tile,
                i64::from(column * (size + GAP)),
                i64::from(row * (size + GAP)),
            );
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|err| RenderError::Encode(err.to_string()))?;
    Ok(bytes.into_inner())
}

/// Render many states of a scene as separate images, all framed alike.
pub fn render_frames<S: AsRef<[Instance]> + Sync>(
    states: &[S],
    view: View,
    size: u32,
    focus: Option<Focus>,
    look: Look,
) -> Result<Vec<RgbImage>, RenderError> {
    check_size(size)?;
    check_look(look)?;
    let framing = Framing::fitted(states, focus, &[view], look)?[0];
    Ok(each(states, look, |state| {
        render_view(world_triangles(state.as_ref()), view, &framing, size, look)
    }))
}

/// Render one image with a framing worked out before.
pub fn render_image(
    instances: &[Instance],
    view: View,
    framing: &Framing,
    size: u32,
    look: Look,
) -> Result<RgbImage, RenderError> {
    check_size(size)?;
    check_look(look)?;
    Ok(render_view(
        world_triangles(instances),
        view,
        framing,
        size,
        look,
    ))
}

fn check_look(look: Look) -> Result<(), RenderError> {
    match look {
        Look::Studio { samples, .. } if !(1..=MAX_SAMPLES).contains(&samples) => Err(
            RenderError::Invalid(format!("samples must be 1 to {MAX_SAMPLES}, got {samples}")),
        ),
        _ => Ok(()),
    }
}

/// Map in order. Drafts run side by side; a studio picture keeps all processors busy
/// by itself, and needs much more memory.
fn each<T: Sync, R: Send>(items: &[T], look: Look, run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    match look {
        Look::Draft => parallel_map(items, run),
        Look::Studio { .. } => items.iter().map(run).collect(),
    }
}

fn check_size(size: u32) -> Result<(), RenderError> {
    if (16..=MAX_VIEW_SIZE).contains(&size) {
        return Ok(());
    }
    Err(RenderError::Invalid(format!(
        "view size must be 16 to {MAX_VIEW_SIZE} pixels, got {size}"
    )))
}

/// What the camera looks at, and how far the scene reaches from there.
#[derive(Debug, Clone, Copy)]
pub struct Framing {
    focus: Focus,
    extent: f32,
    /// Height of the lowest point.
    lowest: f32,
    /// How a single view fills its picture, instead of being ready for any.
    fit: Option<Fit>,
}

#[derive(Debug, Clone, Copy)]
struct Fit {
    /// The camera moves so much to its right and up.
    aside: Vec2,
    /// Its distance from the center, or if parallel, half the width of the picture in meters.
    size: f32,
}

fn world_points<S: AsRef<[Instance]>>(states: &[S]) -> impl Iterator<Item = Vec3> + '_ {
    states.iter().flat_map(|s| s.as_ref()).flat_map(|instance| {
        let mesh = &instance.mesh;
        let place = |i: &u32| {
            let point = mesh.positions[*i as usize].into();
            instance.transform.transform_point3(point)
        };
        mesh.indices.iter().map(place)
    })
}

impl Framing {
    /// Frame everything in all of the states for each view, as large as it fits.
    /// Parallel views have the same scale, to be compared. A `focus` is framed as it is.
    fn fitted<S: AsRef<[Instance]>>(
        states: &[S],
        focus: Option<Focus>,
        views: &[View],
        look: Look,
    ) -> Result<Vec<Self>, RenderError> {
        let framing = Self::new(states, focus)?;
        if focus.is_some() {
            return Ok(vec![framing; views.len()]);
        }
        // Shadows need some room.
        let margin = match look {
            Look::Draft => 1.06,
            Look::Studio { .. } => 1.15,
        };
        let Focus { center, radius } = framing.focus;
        let mut fits: Vec<Fit> = views
            .iter()
            .map(|view| {
                let camera = Camera::new(*view, &framing);
                // Farthest points to the right, left, top, and bottom. In perspective, how far
                // the edges of the picture have to be out at the center.
                let slope = if camera.parallel {
                    0.0
                } else {
                    camera.half / margin
                };
                let most = world_points(states).fold([f32::NEG_INFINITY; 4], |most, p| {
                    let p = p - center;
                    let (x, y) = (p.dot(camera.right), p.dot(camera.up));
                    let nearer = p.dot(camera.forward) * slope;
                    let out = [x - nearer, -x - nearer, y - nearer, -y - nearer];
                    std::array::from_fn(|i| most[i].max(out[i]))
                });
                let [right, left, top, bottom] = most;
                let aside = Vec2::new(right - left, top - bottom) * 0.5;
                let half = (right + left).max(top + bottom) * 0.5;
                let size = if camera.parallel {
                    half.max(radius * 0.01) * margin
                } else {
                    // Any closer, the front would look distorted.
                    (half / slope).max(radius * 1.5)
                };
                Fit { aside, size }
            })
            .collect();
        let parallel = |view: &View| matches!(view, View::Axis { .. });
        let shared = views.iter().zip(&fits).filter(|(view, _)| parallel(view));
        let shared = shared.map(|(_, fit)| fit.size).fold(0.0, f32::max);
        for (_, fit) in views.iter().zip(&mut fits).filter(|(v, _)| parallel(v)) {
            fit.size = shared;
        }
        let with = |fit| Self {
            fit: Some(fit),
            ..framing
        };
        Ok(fits.into_iter().map(with).collect())
    }

    /// Frame everything in all of the states, or a `focus`.
    pub fn new<S: AsRef<[Instance]>>(
        states: &[S],
        focus: Option<Focus>,
    ) -> Result<Self, RenderError> {
        let points = || world_points(states);
        let (min, max) = points().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(p), hi.max(p))
        });
        let center = (min + max) * 0.5;
        let radius = points().map(|p| p.distance(center)).fold(0.0, f32::max);
        if !min.is_finite() || !radius.is_finite() || radius <= 0.0 {
            return Err(RenderError::Empty);
        }
        let focus = focus.unwrap_or(Focus { center, radius });
        if !focus.center.is_finite() || !focus.radius.is_finite() || focus.radius <= 0.0 {
            return Err(RenderError::Invalid(
                "focus needs a finite center and a radius greater than 0".into(),
            ));
        }
        Ok(Self {
            focus,
            extent: radius + center.distance(focus.center),
            lowest: min.y,
            fit: None,
        })
    }
}

fn world_triangles(instances: &[Instance]) -> Vec<Triangle> {
    let mut out = Vec::new();
    for instance in instances {
        let mesh = &instance.mesh;
        let normal_matrix = instance.transform.inverse().transpose();
        let mirrored = instance.transform.determinant() < 0.0;
        let smooth = mesh.normals.len() == mesh.positions.len();
        let mut looks = mesh.looks().into_iter().map(|(area, range)| {
            let surface = area.map_or(instance.surface.clone(), |area| {
                let [r, g, b, opacity] = area.color;
                Arc::new(Surface {
                    color: [r, g, b],
                    metallic: area.metallic,
                    roughness: area.roughness,
                    emissive: area.emissive,
                    opacity,
                    texture: None,
                })
            });
            (surface, range.end)
        });
        let (mut surface, mut end) = (instance.surface.clone(), 0);
        for (index, t) in mesh.indices.chunks_exact(3).enumerate() {
            if index >= end {
                (surface, end) = looks.next().unwrap_or((surface, usize::MAX));
            }
            let mut t = [t[0] as usize, t[1] as usize, t[2] as usize];
            if mirrored {
                t.swap(1, 2);
            }
            let points = t.map(|v| {
                instance
                    .transform
                    .transform_point3(mesh.positions[v].into())
            });
            let face = (points[1] - points[0])
                .cross(points[2] - points[0])
                .normalize_or_zero();
            let normals = if smooth {
                t.map(|v| {
                    normal_matrix
                        .transform_vector3(mesh.normals[v].into())
                        .normalize_or(face)
                })
            } else {
                [face; 3]
            };
            let uvs = if mesh.uvs.len() == mesh.positions.len() {
                t.map(|v| mesh.uvs[v].into())
            } else {
                [Vec2::ZERO; 3]
            };
            out.push(Triangle {
                points,
                normals,
                uvs,
                surface: surface.clone(),
            });
        }
    }
    out
}

fn background(down: f32) -> Vec3 {
    BACKGROUND_TOP.lerp(BACKGROUND_BOTTOM, down)
}

/// Where a view is seen from.
struct Camera {
    eye: Vec3,
    forward: Vec3,
    right: Vec3,
    up: Vec3,
    /// Half the width of the picture: per unit of distance, or in meters if parallel.
    half: f32,
    parallel: bool,
}

impl Camera {
    fn new(view: View, framing: &Framing) -> Self {
        let Focus { center, radius } = framing.focus;
        let (from, distance, up, half, parallel) = match view {
            View::Orbit { azimuth, elevation } => {
                let (a, e) = (
                    azimuth.to_radians(),
                    elevation.clamp(-89.0, 89.0).to_radians(),
                );
                let from = Vec3::new(a.sin() * e.cos(), e.sin(), a.cos() * e.cos());
                let half = FIELD_OF_VIEW.to_radians() * 0.5;
                (from, radius * 1.04 / half.sin(), Vec3::Y, half.tan(), false)
            }
            View::Axis { from, up } => (from, framing.extent * 2.0, up, radius * 1.04, true),
        };
        let forward = -from;
        let right = forward.cross(up).normalize();
        let up = right.cross(forward);
        let (mut distance, mut half, mut aside) = (distance, half, Vec3::ZERO);
        if let Some(fit) = &framing.fit {
            aside = right * fit.aside.x + up * fit.aside.y;
            *(if parallel { &mut half } else { &mut distance }) = fit.size;
        }
        Self {
            eye: center + aside + from * distance,
            forward,
            right,
            up,
            half,
            parallel,
        }
    }

    /// Ray through a point of the picture, from 0 to 1 rightward and downward.
    fn ray(&self, x: f32, y: f32) -> bvh::Ray {
        let aside = (self.right * (2.0 * x - 1.0) + self.up * (1.0 - 2.0 * y)) * self.half;
        if self.parallel {
            bvh::Ray {
                origin: self.eye + aside,
                direction: self.forward,
            }
        } else {
            bvh::Ray {
                origin: self.eye,
                direction: (self.forward + aside).normalize(),
            }
        }
    }
}

fn render_view(
    triangles: Vec<Triangle>,
    view: View,
    framing: &Framing,
    size: u32,
    look: Look,
) -> RgbImage {
    let camera = Camera::new(view, framing);
    match look {
        Look::Draft => render_draft(&triangles, &camera, framing, size),
        Look::Studio { samples, floor } => {
            let stage = Stage::with_camera(triangles, camera, framing, floor, size);
            stage.develop(&stage.expose_up_to(samples))
        }
    }
}

fn render_draft(triangles: &[Triangle], camera: &Camera, framing: &Framing, size: u32) -> RgbImage {
    let Focus { center, radius } = framing.focus;
    let extent = framing.extent;
    let side = size * SAMPLES;
    let (projection, near, far) = if camera.parallel {
        let r = camera.half;
        let (near, far) = (extent * 0.9, extent * 3.1);
        (Mat4::orthographic_rh(-r, r, -r, r, near, far), near, far)
    } else {
        let distance = (center - camera.eye).dot(camera.forward);
        let near = (distance - extent * 1.06).max(distance * 0.05);
        let far = distance + extent * 1.06;
        let fov = FIELD_OF_VIEW.to_radians();
        (Mat4::perspective_rh(fov, 1.0, near, far), near, far)
    };
    let world_to_view = Mat4::look_to_rh(camera.eye, camera.forward, camera.up);
    let clip = projection * world_to_view;
    // Lights follow the camera so no view is ever unlit.
    let to_world = world_to_view.inverse();
    let key = to_world
        .transform_vector3(Vec3::new(-0.45, 0.7, 0.75))
        .normalize();
    let fill = to_world
        .transform_vector3(Vec3::new(0.8, 0.1, 0.5))
        .normalize();

    let lights = Lights { key, fill };
    let toward_camera = camera.parallel.then_some(-camera.forward);

    let mut depth = vec![f32::INFINITY; (side * side) as usize];
    let mut color: Vec<Vec3> = (0..side * side)
        .map(|i| background((i / side) as f32 / side as f32))
        .collect();

    let (solid, mut glass): (Vec<&Triangle>, Vec<&Triangle>) =
        triangles.iter().partition(|t| t.surface.opacity >= 1.0);
    // Glass is laid over the rest, the farthest first.
    let away = |t: &Triangle| {
        let middle = (t.points[0] + t.points[1] + t.points[2]) / 3.0;
        (middle - camera.eye).dot(camera.forward)
    };
    glass.sort_by(|a, b| away(b).total_cmp(&away(a)));
    // Depth of the closest glass, if it is in front of everything else.
    let mut panes = if glass.is_empty() {
        Vec::new()
    } else {
        vec![f32::INFINITY; depth.len()]
    };

    for triangle in solid.into_iter().chain(glass) {
        let clear = triangle.surface.opacity < 1.0;
        // Anything reaching behind the near plane is too close to be drawn.
        let forward = |p: Vec3| -world_to_view.transform_point3(p).z;
        if triangle.points.iter().any(|p| forward(*p) < near) {
            continue;
        }
        let mut inv_w = [0.0; 3];
        let mut screen = [Vec3::ZERO; 3];
        for i in 0..3 {
            let p = clip * triangle.points[i].extend(1.0);
            inv_w[i] = 1.0 / p.w;
            let ndc = p.truncate() / p.w;
            screen[i] = Vec3::new(
                (ndc.x * 0.5 + 0.5) * side as f32,
                (0.5 - ndc.y * 0.5) * side as f32,
                ndc.z,
            );
        }
        let edge =
            |a: Vec3, b: Vec3, x: f32, y: f32| (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
        let area = edge(screen[0], screen[1], screen[2].x, screen[2].y);
        if area == 0.0 {
            continue;
        }
        // Texture area per pixel picks how blurred a texture copy to read.
        let [t0, t1, t2] = triangle.uvs;
        let uv_per_pixel = ((t1 - t0).perp_dot(t2 - t0) / area).abs();
        // Screen y points down, so front faces have negative area. Back faces stay
        // visible in magenta: they reveal holes and inside-out meshes.
        let back = area > 0.0;
        if clear && back {
            continue;
        }
        let low = screen[0].min(screen[1]).min(screen[2]);
        let high = screen[0].max(screen[1]).max(screen[2]);
        let range = |low: f32, high: f32| {
            let last = side as f32 - 1.0;
            (low.floor().clamp(0.0, last) as u32)..=(high.ceil().clamp(0.0, last) as u32)
        };
        for y in range(low.y, high.y) {
            for x in range(low.x, high.x) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w = [
                    edge(screen[1], screen[2], px, py) / area,
                    edge(screen[2], screen[0], px, py) / area,
                    edge(screen[0], screen[1], px, py) / area,
                ];
                if w.iter().any(|w| *w < 0.0) {
                    continue;
                }
                let z = w[0] * screen[0].z + w[1] * screen[1].z + w[2] * screen[2].z;
                let slot = (y * side + x) as usize;
                if z >= depth[slot] {
                    continue;
                }
                let shown = if back {
                    Vec3::new(0.85, 0.1, 0.65)
                } else {
                    let weights: [f32; 3] = std::array::from_fn(|i| w[i] * inv_w[i]);
                    let total: f32 = weights.iter().sum();
                    let blend = |values: [Vec3; 3]| {
                        (0..3).map(|i| values[i] * weights[i]).sum::<Vec3>() / total
                    };
                    let normal = blend(triangle.normals).normalize_or(Vec3::Y);
                    let point = blend(triangle.points);
                    let uv = blend(triangle.uvs.map(|uv| uv.extend(0.0))).truncate();
                    let to_eye =
                        toward_camera.unwrap_or_else(|| (camera.eye - point).normalize_or(Vec3::Y));
                    let linear =
                        shade(&triangle.surface, normal, to_eye, uv, uv_per_pixel, &lights);
                    let shown = Vec3::from(linear.to_array().map(linear_to_srgb));
                    if clear {
                        // More at the rims, as reflections are strongest there, and
                        // always enough to be seen.
                        let rim = (1.0 - normal.dot(to_eye).clamp(0.0, 1.0)).powi(3) * 0.5;
                        let cover = 1.0 - (1.0 - triangle.surface.opacity) * (1.0 - rim);
                        panes[slot] = panes[slot].min(z);
                        color[slot] = color[slot].lerp(shown, cover.max(0.15));
                        continue;
                    }
                    shown
                };
                depth[slot] = z;
                color[slot] = shown;
            }
        }
    }
    // Back to distance from the camera, so depth steps mean the same everywhere.
    for d in depth.iter_mut().chain(&mut panes).filter(|d| d.is_finite()) {
        *d = if camera.parallel {
            near + *d * (far - near)
        } else {
            near * far / (far - *d * (far - near))
        };
    }
    outline(&depth, &mut color, side, radius * 0.008);
    if !panes.is_empty() {
        outline(&panes, &mut color, side, radius * 0.008);
    }

    RgbImage::from_fn(size, size, |x, y| {
        let mut sum = Vec3::ZERO;
        for sy in 0..SAMPLES {
            for sx in 0..SAMPLES {
                sum += color[((y * SAMPLES + sy) * side + x * SAMPLES + sx) as usize];
            }
        }
        let c = (sum / (SAMPLES * SAMPLES) as f32).clamp(Vec3::ZERO, Vec3::ONE) * 255.0;
        Rgb([c.x.round() as u8, c.y.round() as u8, c.z.round() as u8])
    })
}

/// Darken silhouettes and depth steps larger than `step`.
///
/// Without this, recesses vanish in axis views where all faces share a shade.
fn outline(depth: &[f32], color: &mut [Vec3], side: u32, step: f32) {
    let at = |x: u32, y: u32| depth[(y * side + x) as usize];
    for y in 1..side - 1 {
        for x in 1..side - 1 {
            let here = at(x, y);
            if !here.is_finite() {
                continue;
            }
            // Second differences ignore slopes and respond to steps only.
            let jump =
                |a: f32, b: f32| a.is_infinite() || b.is_infinite() || a + b - 2.0 * here > step;
            if jump(at(x - 1, y), at(x + 1, y)) || jump(at(x, y - 1), at(x, y + 1)) {
                color[(y * side + x) as usize] *= 0.45;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(color: [f32; 3]) -> Arc<Surface> {
        Arc::new(Surface {
            color,
            roughness: 1.0,
            ..Surface::default()
        })
    }

    /// A front-facing (+Z) unit triangle pair.
    fn quad(flip: bool) -> Instance {
        let indices = if flip {
            vec![0, 2, 1, 0, 3, 2]
        } else {
            vec![0, 1, 2, 0, 2, 3]
        };
        Instance {
            mesh: Arc::new(MeshAssetData {
                positions: vec![
                    [-1.0, -1.0, 0.0],
                    [1.0, -1.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [-1.0, 1.0, 0.0],
                ],
                indices,
                ..MeshAssetData::default()
            }),
            transform: Mat4::IDENTITY,
            surface: paint([0.0, 1.0, 0.0]),
        }
    }

    fn center_pixel(instances: &[Instance], view: &str) -> [u8; 3] {
        let view = View::parse(view).expect("view");
        let png = render_png(instances, &[view], 64, None, Look::Draft).expect("png");
        image::load_from_memory(&png)
            .expect("decode")
            .to_rgb8()
            .get_pixel(32, 32)
            .0
    }

    #[test]
    fn front_faces_are_lit_and_back_faces_flagged() {
        let [r, g, b] = center_pixel(&[quad(false)], "front");
        assert!(g > 150 && r < 90 && b < 90);
        let [r, g, _] = center_pixel(&[quad(true)], "front");
        assert!(r > 150 && g < 100);
    }

    #[test]
    fn nearer_surfaces_hide_farther_ones() {
        let mut near = quad(false);
        near.surface = paint([1.0, 0.0, 0.0]);
        near.transform = Mat4::from_translation(Vec3::Z);
        for order in [[quad(false), near.clone()], [near, quad(false)]] {
            let [r, g, _] = center_pixel(&order, "front");
            assert!(r > 150 && g < 90);
        }
    }

    #[test]
    fn recesses_are_outlined_in_axis_views() {
        let mut step = quad(false);
        step.transform = Mat4::from_scale_rotation_translation(
            Vec3::splat(0.5),
            c3d_core::math::Quat::IDENTITY,
            Vec3::Z * 0.1,
        );
        let view = View::parse("front").expect("view");
        let png = render_png(&[quad(false), step], &[view], 256, None, Look::Draft).expect("png");
        let image = image::load_from_memory(&png).expect("decode").to_rgb8();
        let row: Vec<u8> = (40..128).map(|x| image.get_pixel(x, 128)[1]).collect();
        let (low, high) = (row.iter().min(), row.iter().max());
        assert!(high.expect("row") - low.expect("row") > 40);
    }

    #[test]
    fn views_tile_into_a_sheet() {
        let views = ["front", "top", "right", "iso"].map(|v| View::parse(v).expect("view"));
        let png = render_png(&[quad(false)], &views, 32, None, Look::Draft).expect("png");
        let image = image::load_from_memory(&png).expect("decode");
        assert_eq!((image.width(), image.height()), (68, 68));
    }

    #[test]
    fn textures_are_sampled_the_right_way_up() {
        // Red top half, blue bottom half.
        let image = RgbImage::from_fn(8, 8, |_, y| {
            Rgb(if y < 4 { [255, 0, 0] } else { [0, 0, 255] })
        });
        let mut quad = quad(false);
        Arc::make_mut(&mut quad.mesh).uvs = vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
        quad.surface = Arc::new(Surface {
            color: [1.0; 3],
            texture: Some(Arc::new(TextureImage::new(&image))),
            ..Surface::default()
        });
        let view = View::parse("front").expect("view");
        let png = render_png(&[quad], &[view], 64, None, Look::Draft).expect("png");
        let image = image::load_from_memory(&png).expect("decode").to_rgb8();
        let (top, bottom) = (image.get_pixel(32, 20), image.get_pixel(32, 44));
        assert!(top[0] > 150 && top[2] < 100, "{top:?}");
        assert!(bottom[2] > 150 && bottom[0] < 100, "{bottom:?}");
    }

    #[test]
    fn orbit_views_take_angles() {
        assert_eq!(
            View::parse("orbit:-30:12.5"),
            Some(View::Orbit {
                azimuth: -30.0,
                elevation: 12.5
            })
        );
        for bad in ["orbit:1", "orbit:a:1", "orbit:nan:1", "side"] {
            assert_eq!(View::parse(bad), None);
        }
    }

    #[test]
    fn focus_frames_a_detail() {
        // A small red square to the right of the green one.
        let mut detail = quad(false);
        detail.surface = paint([1.0, 0.0, 0.0]);
        detail.transform =
            Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0)) * Mat4::from_scale(Vec3::splat(0.1));
        let scene = [quad(false), detail];
        let shoot = |view: &str, radius| {
            let focus = Focus {
                center: Vec3::new(5.0, 0.0, 0.0),
                radius,
            };
            let view = View::parse(view).expect("view");
            render_png(&scene, &[view], 64, Some(focus), Look::Draft)
        };
        for view in ["front", "orbit:0:0", "orbit:80:0"] {
            let png = shoot(view, 0.15).expect("png");
            let image = image::load_from_memory(&png).expect("decode").to_rgb8();
            let [r, g, _] = image.get_pixel(32, 32).0;
            assert!(r > g + 60, "{view}");
        }
        assert!(matches!(shoot("front", 0.0), Err(RenderError::Invalid(_))));
    }

    #[test]
    fn pictures_are_filled() {
        // A long thin plate, whose middle is not the middle of its picture.
        let mut plate = quad(false);
        plate.transform = Mat4::from_scale(Vec3::new(0.4, 5.0, 1.0));
        for name in ["front", "orbit:0:0", "orbit:0:50", "orbit:5:-50"] {
            let view = View::parse(name).expect("view");
            let png = render_png(&[plate.clone()], &[view], 128, None, Look::Draft).expect("png");
            let image = image::load_from_memory(&png).expect("decode").to_rgb8();
            let green = |y: u32| {
                (0..128).any(|x| {
                    let [r, g, _] = image.get_pixel(x, y).0;
                    g > r.saturating_add(40)
                })
            };
            let rows: Vec<u32> = (0..128).filter(|y| green(*y)).collect();
            let (first, last) = (rows[0], 127 - rows[rows.len() - 1]);
            assert!(
                (1..12).contains(&first) && (1..12).contains(&last),
                "{name}: {first} {last}"
            );
        }
    }

    #[test]
    fn sheets_put_states_in_columns_and_views_in_rows() {
        let mut moved = quad(false);
        moved.surface = paint([1.0, 0.0, 0.0]);
        moved.transform = Mat4::from_translation(Vec3::X * 4.0);
        let states = [vec![quad(false)], vec![moved]];
        let views = ["front", "back"].map(|v| View::parse(v).expect("view"));
        let png = render_sheet(&states, &views, 64, None, Look::Draft).expect("png");
        let image = image::load_from_memory(&png).expect("decode").to_rgb8();
        assert_eq!(image.dimensions(), (64 * 2 + GAP, 64 * 2 + GAP));
        // Shared framing: the first state sits left, the second right.
        let [r, g, _] = image.get_pixel(14, 32).0;
        assert!(g > r + 60);
        let [r, g, _] = image.get_pixel(64 + GAP + 50, 32).0;
        assert!(r > g + 60);
        // The second row looks from behind, at magenta back faces, mirrored.
        let [r, g, b] = image.get_pixel(50, 64 + GAP + 32).0;
        assert!(r > g + 60 && b > g + 60);
        let frames = render_frames(&states, views[0], 64, None, Look::Draft).expect("frames");
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[1].get_pixel(50, 32),
            image.get_pixel(64 + GAP + 50, 32)
        );
    }

    #[test]
    fn empty_scenes_are_an_error() {
        let view = View::parse("iso").expect("view");
        assert_eq!(
            render_png(&[], &[view], 64, None, Look::Draft),
            Err(RenderError::Empty)
        );
    }

    #[test]
    fn drafts_show_through_glass_from_the_front() {
        let pane = |z: f32, flip: bool, opacity: f32| Instance {
            transform: Mat4::from_translation(Vec3::Z * z),
            surface: Arc::new(Surface {
                color: [0.8, 0.0, 0.0],
                opacity,
                ..Surface::default()
            }),
            ..quad(flip)
        };
        let wall = center_pixel(&[quad(false)], "front");
        // The wall is green, the glass red; the order in the scene does not matter.
        for scene in [
            [pane(0.5, false, 0.5), quad(false)],
            [quad(false), pane(0.5, false, 0.5)],
        ] {
            let mixed = center_pixel(&scene, "front");
            assert!(
                mixed[0] > wall[0] + 40 && mixed[1] > 60,
                "{mixed:?} {wall:?}"
            );
        }
        // Backs of glass, and glass behind the wall, change nothing.
        for hidden in [pane(0.5, true, 0.5), pane(-0.5, false, 0.5)] {
            assert_eq!(center_pixel(&[quad(false), hidden], "front"), wall);
        }
        let clear = center_pixel(&[quad(false), pane(0.5, false, 0.0)], "front");
        assert_ne!(clear, wall);
    }
}
