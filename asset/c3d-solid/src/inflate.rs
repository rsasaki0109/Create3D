//! Solids that swell from an outline like a cushion, as thick as is wanted at some places.
//!
//! With `u` the harmonic mean of the distances from a point to the outline in all directions, the
//! surface is where z² = m u. As `u` goes to 0 evenly at the outline and is smooth inside, the
//! solid is round there and smooth elsewhere, whatever the outline is. A strip becomes an
//! elliptic cylinder. `m` is a smooth function that makes the thickness right.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::{DVec2, Length};
use serde::Deserialize;

use crate::field::Curves;
use crate::outline::{trace_eased, turning, OutlinePoint};
use crate::polygon::Polygon;
use crate::{MeshField, Vec3};

/// Cells of the surface along the longest side, and of the table of heights in each of them.
const CELLS: f64 = 110.0;
const FINE: usize = 2;
/// Least number of cells in half of the thickness.
const LAYERS: f64 = 10.0;
/// Nodes closer to the surface than this share of a cell move onto it.
const SNAP: f64 = 0.3;
/// How far a given thickness has an effect, as a share of the size.
const REACH: f64 = 0.4;
const MOST_PLACES: usize = 200;

#[derive(Debug, Deserialize)]
#[serde(
    untagged,
    expecting = "expected the largest thickness, or a list of [x, y, thickness]"
)]
pub(crate) enum Thickness {
    Most(f64),
    Places(Vec<[f64; 3]>),
}

/// So many bodies are kept, as a recipe is read again for every step of the work on it.
const MOST_KEPT: usize = 8;

/// A body, and which of its points moved how far.
type Bent = (Inflate, Vec<(usize, f64)>);
type Made = Result<Bent, String>;

/// What was made lately, by the description, the latest last.
static KEPT: Mutex<Vec<(String, Bent)>> = Mutex::new(Vec::new());

#[derive(Debug, Clone)]
pub(crate) struct Inflate {
    surface: Arc<(MeshField, Curves)>,
    /// -1 on mirrored axes.
    flip: Vec3,
    bounds: (Vec3, Vec3),
}

impl Inflate {
    /// Tells as well which points moved how far to keep to `bend`, see `trace_eased`.
    pub(crate) fn new(points: &[OutlinePoint], thickness: &Thickness, bend: Option<f64>) -> Made {
        let key = format!("{points:?} {thickness:?} {bend:?}");
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(place) = kept.iter().position(|(other, _)| *other == key) {
            // The latest is the last one.
            kept[place..].rotate_left(1);
            return Ok(kept[kept.len() - 1].1.clone());
        }
        drop(kept);
        let made = Self::make(points, thickness, bend)?;
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        kept.push((key, made.clone()));
        let old = kept.len().saturating_sub(MOST_KEPT);
        kept.drain(..old);
        Ok(made)
    }

    fn make(points: &[OutlinePoint], thickness: &Thickness, bend: Option<f64>) -> Made {
        let (outline, moved) = trace_eased(points, false, bend)?;
        let heights = Heights::new(&outline, thickness)?;
        let (surface, top) = heights.surface()?;
        let (low, high) = heights.bounds;
        let body = Self {
            surface: Arc::new(surface),
            flip: Vec3::ONE,
            bounds: (low.extend(-top), high.extend(top)),
        };
        Ok((body, moved))
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        self.surface
            .0
            .curved_distance(p * self.flip, &self.surface.1)
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let (a, b) = (self.bounds.0 * self.flip, self.bounds.1 * self.flip);
        (a.min(b), a.max(b))
    }

    /// Thickness where it is thickest.
    #[cfg(test)]
    fn thickest(&self) -> f64 {
        self.bounds.1.z * 2.0
    }

    /// Mirrored at the planes of the axes where `flip` is -1.
    pub(crate) fn mirrored(&self, flip: Vec3) -> Self {
        Self {
            flip: self.flip * flip,
            ..self.clone()
        }
    }
}

/// The harmonic mean mentioned above, up to a factor. Negative outside.
fn room(outline: &[DVec2], p: DVec2) -> f64 {
    let mut sum = 0.0;
    let mut a = outline[outline.len() - 1] - p;
    let mut from = a.size();
    for corner in outline {
        let b = *corner - p;
        let to = b.size();
        // The tangent of half the angle, by the way that is exact. Infinite on the outline itself.
        let (across, along) = (a.perp_dot(b), a.dot(b));
        let half = if along > 0.0 {
            across / (from * to + along)
        } else {
            (from * to - along) / across
        };
        sum += half * (1.0 / from + 1.0 / to);
        (a, from) = (b, to);
    }
    if sum.is_finite() {
        1.0 / sum
    } else {
        0.0
    }
}

/// The logarithm of `m`: a mean and what each given place adds to it.
struct Swell {
    mean: f64,
    places: Vec<(DVec2, f64)>,
    reach: f64,
}

/// A bell that is smooth enough for the surface not to show it (Matérn 5/2).
fn bell(distance: f64) -> f64 {
    let d = distance * 5f64.sqrt();
    (1.0 + d + d * d / 3.0) * (-d).exp()
}

impl Swell {
    /// Passes through all values, with the mean that needs the least correction.
    fn new(given: &[(DVec2, f64)], reach: f64) -> Option<Self> {
        let count = given.len();
        let mut rows: Vec<Vec<f64>> = (0..count)
            .map(|i| {
                let near = |j: usize| bell(given[i].0.gap(given[j].0) / reach);
                let same = |j: usize| if i == j { 1e-10 } else { 0.0 };
                let mut row: Vec<f64> = (0..count).map(|j| near(j) + same(j)).collect();
                row.extend([given[i].1, 1.0]);
                row
            })
            .collect();
        for column in 0..count {
            let best = (column..count).max_by(|a, b| {
                let size = |row: &usize| rows[*row][column].abs();
                size(a).total_cmp(&size(b))
            })?;
            rows.swap(column, best);
            let pivot = rows[column].clone();
            if pivot[column].abs() < 1e-14 {
                return None;
            }
            for (i, row) in rows.iter_mut().enumerate() {
                if i != column {
                    let factor = row[column] / pivot[column];
                    for (value, above) in row.iter_mut().zip(&pivot) {
                        *value -= factor * above;
                    }
                }
            }
        }
        let solved = |k: usize| -> Vec<f64> {
            (0..count)
                .map(|i| rows[i][count + k] / rows[i][i])
                .collect()
        };
        let (values, ones) = (solved(0), solved(1));
        let mean = values.iter().sum::<f64>() / ones.iter().sum::<f64>();
        let weights = values.iter().zip(&ones).map(|(v, one)| v - mean * one);
        Some(Self {
            mean,
            places: given.iter().map(|(p, _)| *p).zip(weights).collect(),
            reach,
        })
    }

    fn at(&self, p: DVec2) -> f64 {
        let add = |(place, weight): &(DVec2, f64)| weight * bell(p.gap(*place) / self.reach);
        self.mean + self.places.iter().map(add).sum::<f64>()
    }
}

/// The square of the height over a plane, as a table.
struct Heights {
    bounds: (DVec2, DVec2),
    origin: DVec2,
    /// Distance between places in the table.
    step: f64,
    dims: [usize; 2],
    squares: Vec<f64>,
    /// The largest height.
    top: f64,
}

impl Heights {
    fn new(outline: &Polygon, thickness: &Thickness) -> Result<Self, String> {
        let points = outline.points();
        let start = (DVec2::INFINITY, DVec2::NEG_INFINITY);
        let (low, high) = points
            .iter()
            .fold(start, |(low, high), p| (low.min(*p), high.max(*p)));
        let size = high - low;
        let middle = (low + high) * 0.5;
        // Positive inside, whichever way the outline goes around.
        let sign = turning(points.iter().copied()).signum();
        let swell = match thickness {
            Thickness::Most(most) => {
                if !(*most > 0.0 && most.is_finite()) {
                    return Err(format!("`thickness` must be above 0, got {most}"));
                }
                None
            }
            Thickness::Places(places) => {
                if places.is_empty() || places.len() > MOST_PLACES {
                    return Err(format!("`thickness` needs 1 to {MOST_PLACES} places"));
                }
                let mut given: Vec<(DVec2, f64)> = Vec::new();
                for (i, [x, y, thick]) in places.iter().enumerate() {
                    let p = DVec2::new(*x, *y);
                    let inside = outline.distance(p, false) < -1e-3 * size.max_element();
                    if !(*thick > 0.0 && thick.is_finite()) {
                        return Err(format!("`thickness` {i} must be above 0, got {thick}"));
                    }
                    if !inside {
                        return Err(format!(
                            "`thickness` {i} is at [{x}, {y}], which is not inside the outline; \
                             at the outline the thickness is 0"
                        ));
                    }
                    if let Some(same) = given
                        .iter()
                        .position(|(q, _)| q.gap(p) < 1e-3 * size.max_element())
                    {
                        return Err(format!("`thickness` {same} and {i} are at the same place"));
                    }
                    let half = thick * 0.5;
                    given.push((p, (half * half / (room(points, p) * sign)).ln()));
                }
                let swell = Swell::new(&given, size.max_element() * REACH);
                Some(swell.ok_or("some places of `thickness` are too close together")?)
            }
        };
        let step = size.max_element() / (CELLS * FINE as f64);
        // Cells start and end beyond the outline, with room for the table to be smooth.
        let pad = FINE * 3;
        let dims = [size.x, size.y].map(|s| {
            let cells = (s / (step * FINE as f64)).ceil() as usize;
            cells * FINE + 2 * pad + 1
        });
        let span = DVec2::new((dims[0] - 1) as f64, (dims[1] - 1) as f64) * step;
        let origin = middle - span * 0.5;
        let mut squares = Vec::with_capacity(dims[0] * dims[1]);
        for j in 0..dims[1] {
            for i in 0..dims[0] {
                let p = origin + DVec2::new(i as f64, j as f64) * step;
                let swell = swell.as_ref().map_or(1.0, |swell| swell.at(p).exp());
                squares.push(room(points, p) * sign * swell);
            }
        }
        let mut most = squares.iter().copied().fold(0.0, f64::max);
        if let Thickness::Most(thick) = thickness {
            let factor = thick * thick * 0.25 / most;
            squares.iter_mut().for_each(|s| *s *= factor);
            most *= factor;
        }
        Ok(Self {
            bounds: (low, high),
            origin,
            step,
            dims,
            squares,
            top: most.sqrt(),
        })
    }

    /// The square of the height, and its slope.
    fn at(&self, p: DVec2) -> (f64, DVec2) {
        let q = (p - self.origin) / self.step;
        let most = DVec2::new((self.dims[0] - 3) as f64, (self.dims[1] - 3) as f64);
        let cell = q.floor().clamp(DVec2::ONE, most);
        let (i, j) = (cell.x as usize, cell.y as usize);
        let t = (q - cell).clamp(DVec2::ZERO, DVec2::ONE);
        // Cubic curves through four values, and their slopes.
        let weights = |t: f64| {
            let (t2, t3) = (t * t, t * t * t);
            [
                [-t + 2.0 * t2 - t3, -1.0 + 4.0 * t - 3.0 * t2],
                [2.0 - 5.0 * t2 + 3.0 * t3, -10.0 * t + 9.0 * t2],
                [t + 4.0 * t2 - 3.0 * t3, 1.0 + 8.0 * t - 9.0 * t2],
                [t3 - t2, 3.0 * t2 - 2.0 * t],
            ]
            .map(|w| w.map(|w| w * 0.5))
        };
        let (across, up) = (weights(t.x), weights(t.y));
        let (mut value, mut slope) = (0.0, DVec2::ZERO);
        for (b, [v, dv]) in up.into_iter().enumerate() {
            let row = (j + b - 1) * self.dims[0] + i - 1;
            for (a, [u, du]) in across.into_iter().enumerate() {
                let square = self.squares[row + a];
                value += square * u * v;
                slope += DVec2::new(du * v, u * dv) * square;
            }
        }
        (value, slope / self.step)
    }

    /// Positive outside, and the direction out of the solid, not of unit length.
    fn beyond(&self, p: Vec3) -> (f64, Vec3) {
        let (square, slope) = self.at(p.truncate());
        (p.z * p.z - square, Vec3::new(-slope.x, -slope.y, 2.0 * p.z))
    }

    /// The closest place on the surface, if that is about as close as `reach`.
    fn onto(&self, p: Vec3, reach: f64) -> Option<Vec3> {
        let mut at = p;
        for _ in 0..6 {
            let (off, way) = self.beyond(at);
            let step = way * (off / way.length_squared().max(1e-300));
            at -= step;
            if at.gap(p) > reach * 2.0 {
                return None;
            }
            if step.size() < reach * 1e-9 {
                break;
            }
        }
        Some(at)
    }

    /// Mesh of the surface with its normals, and the largest height of its corners. Both halves
    /// are mirror images.
    fn surface(&self) -> Result<((MeshField, Curves), f64), String> {
        let wide = self.step * FINE as f64;
        let layers = (self.top / wide).max(LAYERS).ceil() as usize;
        let high = self.top / layers as f64;
        let dims = [
            (self.dims[0] - 1) / FINE + 1,
            (self.dims[1] - 1) / FINE + 1,
            layers + 2,
        ];
        let index = |n: [usize; 3]| n[0] + dims[0] * (n[1] + dims[1] * n[2]);
        let regular = |n: usize| {
            let (i, j, k) = (n % dims[0], n / dims[0] % dims[1], n / dims[0] / dims[1]);
            let at = self.origin + DVec2::new(i as f64, j as f64) * wide;
            at.extend(k as f64 * high)
        };
        let count = dims[0] * dims[1] * dims[2];
        let column = dims[0] * dims[1];
        let squares: Vec<(f64, f64)> = (0..column)
            .map(|n| {
                let (square, slope) = self.at(regular(n).truncate());
                (square, slope.size())
            })
            .collect();
        let mut inside = vec![false; count];
        let mut moved: HashMap<usize, Vec3> = HashMap::new();
        let scale = Vec3::new(1.0 / wide, 1.0 / wide, 1.0 / high);
        for n in 0..count {
            let p = regular(n);
            let (square, steep) = squares[n % column];
            let off = p.z * p.z - square;
            inside[n] = off < 0.0;
            // How much it changes within a cell, at most.
            if off.abs() < (steep * wide + 2.0 * p.z * high + high * high) * 2.0 * SNAP {
                let reach = wide.max(high);
                let near = self.onto(p, reach);
                if let Some(near) = near.filter(|near| ((*near - p) * scale).size() < SNAP) {
                    moved.insert(n, near);
                    inside[n] = false;
                }
            }
        }

        let mut corners: Vec<(Vec3, Vec3)> = Vec::new();
        let mut numbers: HashMap<(usize, usize), u32> = HashMap::new();
        // The corner on the edge from a node inside to one that is not.
        let mut corner = |within: usize, out: usize| -> u32 {
            let snapped = moved.get(&out);
            let key = if snapped.is_some() {
                (out, out)
            } else {
                (within, out)
            };
            *numbers.entry(key).or_insert_with(|| {
                let at = snapped.copied().unwrap_or_else(|| {
                    let (mut a, mut b) = (regular(within), regular(out));
                    for _ in 0..40 {
                        let middle = (a + b) * 0.5;
                        if self.beyond(middle).0 < 0.0 {
                            a = middle;
                        } else {
                            b = middle;
                        }
                    }
                    (a + b) * 0.5
                });
                corners.push((at, self.beyond(at).1.normalize_or(Vec3::Z)));
                corners.len() as u32 - 1
            })
        };
        let mut triangles: Vec<[u32; 3]> = Vec::new();
        // Each cell as six tetrahedra around its diagonal, all turning the same way.
        const SIX: [[usize; 4]; 6] = [
            [0, 1, 3, 7],
            [0, 2, 6, 7],
            [0, 4, 5, 7],
            [0, 3, 2, 7],
            [0, 6, 4, 7],
            [0, 5, 1, 7],
        ];
        const ONE: [[usize; 4]; 4] = [[0, 1, 2, 3], [1, 0, 3, 2], [2, 3, 0, 1], [3, 2, 1, 0]];
        const TWO: [[usize; 4]; 6] = [
            [0, 1, 2, 3],
            [0, 2, 3, 1],
            [0, 3, 1, 2],
            [1, 2, 0, 3],
            [1, 3, 2, 0],
            [2, 3, 0, 1],
        ];
        for k in 0..dims[2] - 1 {
            for j in 0..dims[1] - 1 {
                for i in 0..dims[0] - 1 {
                    let nodes: [usize; 8] = std::array::from_fn(|c| {
                        index([i + (c & 1), j + (c >> 1 & 1), k + (c >> 2 & 1)])
                    });
                    let within = nodes.iter().filter(|n| inside[**n]).count();
                    if within == 0 || within == 8 {
                        continue;
                    }
                    for four in SIX {
                        let four = four.map(|c| nodes[c]);
                        let within = four.iter().filter(|n| inside[**n]).count();
                        match within {
                            1 | 3 => {
                                let alone = |o: &&[usize; 4]| inside[four[o[0]]] == (within == 1);
                                let Some(order) = ONE.iter().find(alone) else {
                                    continue;
                                };
                                let [a, b, c, d] = order.map(|o| four[o]);
                                triangles.push(if within == 1 {
                                    [corner(a, b), corner(a, c), corner(a, d)]
                                } else {
                                    [corner(b, a), corner(d, a), corner(c, a)]
                                });
                            }
                            2 => {
                                let both =
                                    |o: &&[usize; 4]| inside[four[o[0]]] && inside[four[o[1]]];
                                let Some(order) = TWO.iter().find(both) else {
                                    continue;
                                };
                                let [a, b, c, d] = order.map(|o| four[o]);
                                let ring = [corner(a, c), corner(a, d), corner(b, d), corner(b, c)];
                                triangles.push([ring[0], ring[1], ring[2]]);
                                triangles.push([ring[0], ring[2], ring[3]]);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        // The other half has the same corners in the middle plane.
        let half = corners.len();
        let mut mirror = Vec::with_capacity(half);
        for i in 0..half {
            let (at, normal) = corners[i];
            if at.z == 0.0 {
                mirror.push(i as u32);
            } else {
                let flip = Vec3::new(1.0, 1.0, -1.0);
                corners.push((at * flip, normal * flip));
                mirror.push(corners.len() as u32 - 1);
            }
        }
        triangles.retain(|t| {
            let flat = t.iter().all(|c| corners[*c as usize].0.z == 0.0);
            t[0] != t[1] && t[1] != t[2] && t[2] != t[0] && !flat
        });
        let other: Vec<[u32; 3]> = triangles
            .iter()
            .map(|[a, b, c]| [*a, *c, *b].map(|i| mirror[i as usize]))
            .collect();
        triangles.extend(other);
        let top = corners.iter().map(|(at, _)| at.z).fold(0.0, f64::max);
        let mesh = MeshAssetData {
            positions: corners
                .iter()
                .map(|(at, _)| at.as_vec3().to_array())
                .collect(),
            indices: triangles.iter().flatten().copied().collect(),
            ..MeshAssetData::default()
        };
        let field = MeshField::with_points(&mesh, &|i| corners[i].0)?;
        let normals: Vec<_> = triangles
            .iter()
            .map(|t| {
                let of = t.map(|c| corners[c as usize]);
                (of.map(|c| c.0), of.map(|c| c.1))
            })
            .collect();
        let curves = field.curves(&normals);
        Ok(((field, curves), top.max(self.top)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inflate(points: &str, thickness: &str) -> Result<Inflate, String> {
        let points: Vec<OutlinePoint> = serde_json::from_str(points).expect("points");
        let thickness: Thickness = serde_json::from_str(thickness).expect("thickness");
        Inflate::new(&points, &thickness, None).map(|(body, _)| body)
    }

    /// Height of the surface over a place.
    fn height(body: &Inflate, x: f64, y: f64) -> f64 {
        let (mut a, mut b) = (0.0, body.bounds.1.z * 1.5);
        for _ in 0..50 {
            let middle = (a + b) * 0.5;
            if body.distance(Vec3::new(x, y, middle)) < 0.0 {
                a = middle;
            } else {
                b = middle;
            }
        }
        a
    }

    const HORSE: &str = r#"[[8,20,"curve"],[7,25,"curve"],[5,30,"curve"],[4.5,33.5,"curve"],
        [7,36,"curve"],[11,35,"curve"],[15,33.5,"curve"],[18,35.5,"curve"],[18.5,39,"curve"],
        [15,43.5,"curve"],[10.5,49,"curve"],[6.5,53.5,"curve"],[0,57,"curve"],[-4,55.5,"curve"],
        [-8,51,"curve"],[-10.5,44,"curve"],[-11.5,36,"curve"],[-11,28,"curve"],[-9.5,20,"curve"],
        [-9,12],[9,12]]"#;
    const THICK: [[f64; 3]; 6] = [
        [-2.0, 24.0, 16.0],
        [-4.0, 36.0, 13.0],
        [4.0, 45.0, 14.0],
        [14.0, 39.0, 9.0],
        [2.0, 53.0, 8.0],
        [-9.0, 40.0, 7.0],
    ];

    #[test]
    fn a_horse_is_as_thick_as_wanted_and_smooth() {
        let thick = serde_json::to_string(&THICK).expect("json");
        let body = inflate(HORSE, &thick).expect("body");
        for [x, y, thick] in THICK {
            let found = height(&body, x, y) * 2.0;
            assert!((found - thick).abs() < 0.02, "{found} at {x}, {y}");
        }
        let report = body.surface.0.report();
        assert!(report.watertight, "{report:?}");
        assert_eq!(report.shells, 1);
        // The outline is that of the points.
        for (x, y) in [(18.5, 39.0), (4.5, 33.5), (-11.5, 36.0), (7.0, 36.0)] {
            let off = body.distance(Vec3::new(x, y, 0.0));
            assert!(off.abs() < 0.02, "{off} at {x}, {y}");
        }
        // No creases, also where the outline is hollow.
        let normal = |p: Vec3| {
            let d = |axis: Vec3| body.distance(p + axis * 1e-3) - body.distance(p - axis * 1e-3);
            Vec3::new(d(Vec3::X), d(Vec3::Y), d(Vec3::Z)).normalize()
        };
        let mut sharpest = 0.0f64;
        for i in 0..40 {
            for j in 0..60 {
                let (x, y) = (-9.0 + f64::from(i) * 0.6, 16.0 + f64::from(j) * 0.65);
                let places = [(x, y), (x + 0.5, y), (x, y + 0.5)];
                let heights = places.map(|(x, y)| height(&body, x, y));
                if heights.iter().all(|z| *z > 3.0) {
                    let at = |k: usize| normal(places[k].into_vec(heights[k]));
                    sharpest = sharpest.max(at(0).angle_between(at(1)));
                    sharpest = sharpest.max(at(0).angle_between(at(2)));
                }
            }
        }
        assert!(sharpest < 0.35, "{sharpest}");
    }

    trait IntoVec {
        fn into_vec(self, z: f64) -> Vec3;
    }

    impl IntoVec for (f64, f64) {
        fn into_vec(self, z: f64) -> Vec3 {
            Vec3::new(self.0, self.1, z)
        }
    }

    #[test]
    fn a_strip_has_elliptic_sections_and_turns_do_not_matter() {
        for points in [
            "[[-20,-1],[20,-1],[20,1],[-20,1]]",
            "[[-20,1],[20,1],[20,-1],[-20,-1]]",
        ] {
            let body = inflate(points, "0.6").expect("strip");
            assert!((body.thickest() - 0.6).abs() < 1e-3);
            for y in [0.0, 0.5, 0.9] {
                let expected = 0.3 * (1.0f64 - y * y).sqrt();
                let found = height(&body, 0.0, y);
                assert!(
                    (found - expected).abs() < 0.004,
                    "{found}, not {expected}, at {y}"
                );
            }
            let tilted = body.mirrored(Vec3::new(-1.0, 1.0, 1.0));
            assert_eq!(
                tilted.distance(Vec3::new(3.0, 0.2, 1.0)),
                body.distance(Vec3::new(-3.0, 0.2, 1.0))
            );
        }
    }

    #[test]
    fn slanted_sides_are_smooth_up_to_the_outline() {
        let points = "[[20,15],[-20,20],[-20,-20],[20,-15],[20,-5],[-8,-8],[-8,8],[20,5]]";
        let body = inflate(points, "12").expect("body");
        assert!((body.thickest() - 12.0).abs() < 1e-6);
        let report = body.surface.0.report();
        assert!(report.watertight, "{report:?}");
        assert_eq!(report.shells, 1);
        assert!(height(&body, -14.0, 0.0) > 5.0);
    }

    #[test]
    fn faults_are_explained() {
        let square = "[[0,0],[1,0],[1,1],[0,1]]";
        let error = |thickness: &str| inflate(square, thickness).expect_err("must fail");
        assert!(error("0").contains("above 0"));
        assert!(error("[]").contains("1 to"));
        assert!(error("[[0.5,0.5,0.1],[2,0.5,0.1]]").contains("`thickness` 1"));
        assert!(error("[[0.5,0.5,0.1],[0.5,0.5,0.2]]").contains("same place"));
    }
}
