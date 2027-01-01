//! Text on flat faces, cut into the finished mesh along the exact outlines of its letters.
//!
//! Letters are small compared to what they are on. A grid fine enough for them would be far
//! too fine for the rest. So the rest is meshed without them where possible. Wherever this is
//! not sure to give the same solid, the text stays a shape like any other.

use std::collections::{HashMap, HashSet};

use c3d_core::math::DVec2;

use crate::letters::Letters;
use crate::paint::{self, Area, ColorReport, Look, Paint};
use crate::shape::{Place, Shape, Text, Use};
use crate::triangulate::triangulate;
use crate::{analyze, Indexed, Part, Vec3};

/// What counts as on a surface, compared to the size of the part.
const ON: f64 = 1e-7;
/// How far corners of a flat face may be from its plane, in cells. Those next to a rounding are
/// a little off.
const FLAT: f64 = 0.05;
/// Sides of letters that turn by less than this angle are one curved side.
const SMOOTH_COS: f64 = 0.975;
/// Share of an area by which sums of its pieces may be off.
const SAME_AREA: f64 = 1e-6;

/// A part without the text on its flat faces.
pub(crate) struct Plan {
    pub base: Shape,
    /// What colors its surface.
    pub areas: Vec<Area>,
    stamps: Vec<Stamp>,
    /// Distance from a surface that counts as on it.
    on: f64,
}

struct Stamp {
    number: usize,
    letters: Letters,
    place: Place,
    purpose: Use,
    paint: Option<Paint>,
    faces: Vec<Face>,
    /// Height of the flat ends of the letters, if they have any.
    end: Option<f64>,
}

/// A flat face across the letters, at a height along their axis, and where its outside is.
#[derive(Clone, Copy)]
struct Face {
    height: f64,
    up: bool,
}

/// Triangles of the letters themselves, which come last in the mesh.
pub(crate) struct Stamped {
    pub first: usize,
    /// At their corners.
    pub normals: Vec<[Vec3; 3]>,
    pub colors: Vec<ColorReport>,
}

/// Take the text on flat faces out of a part, if there is any. What is found not to fit goes
/// to `left`, and stays in it.
pub(crate) fn plan(part: &Part, shape: &Shape, left: &mut HashSet<usize>) -> Option<Plan> {
    loop {
        match plan_without(part, shape, left) {
            Ok(plan) => return plan,
            Err(number) => left.insert(number),
        };
    }
}

/// The error is the number of a text that does not fit.
fn plan_without(part: &Part, shape: &Shape, left: &HashSet<usize>) -> Result<Option<Plan>, usize> {
    let (mut texts, mut count) = (Vec::new(), 0);
    let base = shape.without_texts(left, &mut count, &mut texts);
    // With the number of paints before each.
    let mut texts: Vec<(usize, Text, usize)> =
        texts.into_iter().map(|(n, text)| (n, text, 0)).collect();
    let mut free: Vec<(usize, Area)> = Vec::new();
    for (index, paint) in part.paint.iter().enumerate() {
        let marks = paint.painted_texts();
        let number = count;
        count += usize::from(marks.is_some());
        match marks {
            Some(marks) if !left.contains(&number) => {
                texts.extend(marks.into_iter().map(|text| (number, text, index)));
            }
            _ => free.extend(paint.as_paint().map(|area| (index, area))),
        }
    }
    if texts.is_empty() {
        return Ok(None);
    }
    let (low, high) = base.bounds();
    let on = (high - low).max_element() * ON;
    let mut stamps: Vec<Stamp> = Vec::new();
    for (number, text, before) in texts {
        let mut stamp = place(&base, text, number, on).ok_or(number)?;
        for (_, area) in free.iter().filter(|(index, _)| *index >= before) {
            let corners = stamp.corners();
            let far = corners.iter().map(|p| area.shape.distance(*p));
            let (low, high) = far.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), d| {
                (low.min(d), high.max(d))
            });
            if high <= on {
                stamp.paint = Some(area.paint.clone());
            } else if low <= on {
                return Err(number);
            }
        }
        // What one puts on must not be in the way of another.
        let (low, high) = stamp.bounds();
        for other in &stamps {
            let (other_low, other_high) = other.bounds();
            if low.cmple(other_high).all() && other_low.cmple(high).all() {
                return Err(number);
            }
        }
        stamps.push(stamp);
    }
    let mut areas = if base.has_paint() {
        base.areas()
    } else {
        Vec::new()
    };
    areas.extend(free.into_iter().map(|(_, area)| area));
    Ok(Some(Plan {
        base,
        areas,
        stamps,
        on,
    }))
}

/// Find the flat faces that a text crosses.
fn place(base: &Shape, text: Text, number: usize, on: f64) -> Option<Stamp> {
    let Text {
        letters,
        half,
        place,
        purpose,
        paint,
    } = text;
    let on = on / place.scale;
    let mut faces: Option<Vec<Face>> = None;
    let points = || letters.letters.iter().flat_map(|l| &l.outlines);
    for p in points().flat_map(|outline| outline.points()) {
        let distance = |z: f64| base.distance(place.out(p.extend(z))) / place.scale;
        let found = crossings(&distance, half, on)?;
        let Some(faces) = &faces else {
            faces = Some(found);
            continue;
        };
        let same = |(a, b): (&Face, &Face)| a.up == b.up && (a.height - b.height).abs() < on * 10.0;
        if faces.len() != found.len() || !faces.iter().zip(&found).all(same) {
            return None;
        }
    }
    let faces = faces?;
    let end = match (purpose, faces.as_slice()) {
        (Use::Raise, [face]) => Some(if face.up { half } else { -half }),
        (Use::Cut, [face]) => Some(if face.up { -half } else { half }),
        (Use::Cut, [Face { up: true, .. }, Face { up: false, .. }]) => None,
        (Use::Paint, [_] | [Face { up: true, .. }, Face { up: false, .. }]) => None,
        _ => return None,
    };
    if end.is_some_and(|end| (end - faces[0].height).abs() < on * 100.0) {
        return None;
    }
    Some(Stamp {
        number,
        letters,
        place,
        purpose,
        paint,
        faces,
        end,
    })
}

/// Surfaces along a line from `half` down to `-half`. None if it runs along one or only
/// touches it. An end that lies on a surface counts as being through it.
fn crossings(distance: &dyn Fn(f64) -> f64, half: f64, on: f64) -> Option<Vec<Face>> {
    const STEPS: usize = 400;
    let mut found = Vec::new();
    let mut z = half;
    // Whether the place before is outside, and where a surface was met.
    let mut outside: Option<bool> = None;
    let mut met: Option<f64> = None;
    for _ in 0..STEPS {
        let d = distance(z);
        if d.abs() <= on {
            let height = z - d.abs();
            let since = *met.get_or_insert(height);
            if since - z > on * 50.0 {
                return None;
            }
        } else {
            let now = d > 0.0;
            if let Some(height) = met.take() {
                if outside == Some(now) {
                    return None;
                }
                found.push(Face { height, up: !now });
            } else if outside.is_some_and(|before| before != now) {
                // Too thin to be noticed in between.
                return None;
            }
            outside = Some(now);
        }
        if z <= -half {
            if let Some(height) = met {
                found.push(Face {
                    height,
                    up: outside?,
                });
            }
            return Some(found);
        }
        z = (z - d.abs().max(on * 4.0)).max(-half);
    }
    None
}

impl Stamp {
    fn points(&self) -> impl Iterator<Item = DVec2> + '_ {
        let outlines = self.letters.letters.iter().flat_map(|l| &l.outlines);
        outlines.flat_map(|outline| outline.points()).copied()
    }

    fn heights(&self) -> impl Iterator<Item = f64> + '_ {
        self.faces.iter().map(|face| face.height).chain(self.end)
    }

    fn corners(&self) -> Vec<Vec3> {
        let at = |z: f64| self.points().map(move |p| self.place.out(p.extend(z)));
        self.heights().flat_map(at).collect()
    }

    fn bounds(&self) -> (Vec3, Vec3) {
        let corners = self.corners();
        corners
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| {
                (low.min(*p), high.max(*p))
            })
    }
}

impl Plan {
    /// Put the text into the mesh of the base. The error is the number of a text that does not
    /// fit into its faces, or would not give the whole `shape`.
    pub(crate) fn apply(
        &self,
        mesh: &mut Indexed,
        looks: &mut Vec<Look>,
        shape: &Shape,
        cell: f64,
    ) -> Result<Stamped, usize> {
        if mesh.labels.is_empty() {
            mesh.labels = vec![0; mesh.triangles.len()];
        }
        let mut given = Given::default();
        // What was colored, to be measured.
        let mut paints: Vec<&Paint> = Vec::new();
        let mut marked = Indexed::default();
        for stamp in &self.stamps {
            let label = stamp.paint.as_ref().map(|paint| {
                let known = looks.iter().position(|look| *look == paint.look);
                known.unwrap_or_else(|| {
                    looks.push(paint.look.clone());
                    looks.len() - 1
                }) as u32
                    + 1
            });
            let (faces, sides) = (mesh.triangles.len(), given.triangles.len());
            let pressed = stamp.press(mesh, &mut given, label, cell);
            let kept = pressed.ok_or(stamp.number)?;
            // Something else may be in what was cut, or cut from what was put on.
            let is_off = |t: &[u32; 3]| {
                let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
                shape.distance((a + b + c) / 3.0).abs() > self.on * 10.0
            };
            if given.triangles[sides..].iter().any(is_off) {
                return Err(stamp.number);
            }
            let Some(paint) = stamp.paint.as_ref().filter(|_| stamp.purpose != Use::Raise) else {
                continue;
            };
            let known = paints.iter().position(|p| *p == paint);
            let mark = known.unwrap_or_else(|| {
                paints.push(paint);
                paints.len() - 1
            }) as u32
                + 1;
            let painted = mesh.triangles[faces.min(kept)..].iter();
            let painted = painted.zip(&mesh.labels[faces.min(kept)..]);
            let painted = painted
                .filter(|(_, l)| stamp.purpose == Use::Paint && Some(**l) == label)
                .map(|(t, _)| t);
            for t in painted.chain(&given.triangles[sides..]) {
                marked.triangles.push(*t);
                marked.labels.push(mark);
            }
        }
        marked.positions.clone_from(&mesh.positions);
        let colors = paint::measure(&marked, &paints, cell);
        let first = mesh.triangles.len();
        mesh.triangles.extend(given.triangles);
        mesh.labels.extend(given.labels);
        drop_unused(mesh);
        if !analyze::analyze_indexed(mesh).watertight {
            return Err(self.stamps[0].number);
        }
        Ok(Stamped {
            first,
            normals: given.normals,
            colors,
        })
    }
}

/// Triangles whose normals are known.
#[derive(Default)]
struct Given {
    triangles: Vec<[u32; 3]>,
    labels: Vec<u32>,
    normals: Vec<[Vec3; 3]>,
}

impl Given {
    fn push(&mut self, turned: bool, t: [u32; 3], normals: [Vec3; 3], label: u32) {
        let (t, normals) = if turned {
            ([t[0], t[2], t[1]], [normals[0], normals[2], normals[1]])
        } else {
            (t, normals)
        };
        self.triangles.push(t);
        self.normals.push(normals);
        self.labels.push(label);
    }
}

/// A face cut along the outlines of letters.
struct Cut {
    /// Triangles inside of the letters, by numbers of their points, and the label there.
    inside: Vec<([usize; 3], u32)>,
    /// Vertices at those points.
    ring: Vec<u32>,
}

impl Stamp {
    /// Returns where the new triangles of the faces start in the mesh.
    fn press(
        &self,
        mesh: &mut Indexed,
        given: &mut Given,
        label: Option<u32>,
        cell: f64,
    ) -> Option<usize> {
        let mut cuts = Vec::new();
        let mut kept = usize::MAX;
        for face in &self.faces {
            let (cut, from) = self.cut(mesh, *face, label, cell)?;
            kept = kept.min(from);
            cuts.push(cut);
        }
        if self.purpose == Use::Paint {
            return Some(kept);
        }
        let points: Vec<DVec2> = self.points().collect();
        let up = self.faces[0].up;
        let near = &cuts[0];
        let far = match (self.end, cuts.get(1)) {
            (Some(end), _) => {
                let start = mesh.positions.len() as u32;
                let place = |p: &DVec2| self.place.out(p.extend(end));
                mesh.positions.extend(points.iter().map(place));
                let ring: Vec<u32> = (start..mesh.positions.len() as u32).collect();
                let normal = self.place.turn(Vec3::Z * if up { 1.0 } else { -1.0 });
                for (t, below) in &near.inside {
                    let label = self.label(label, *below);
                    given.push(!up, t.map(|i| ring[i]), [normal; 3], label);
                }
                ring
            }
            (None, Some(other)) => other.ring.clone(),
            (None, None) => return None,
        };
        let label = self.label(label, near.inside.first()?.1);
        // Sides, with the letter to the left of each.
        let edges: HashSet<(usize, usize)> = near
            .inside
            .iter()
            .flat_map(|([a, b, c], _)| [(*a, *b), (*b, *c), (*c, *a)])
            .collect();
        let mut start = 0;
        for outline in self.letters.letters.iter().flat_map(|l| &l.outlines) {
            let count = outline.points().len();
            let at = |i: usize| start + i % count;
            let is_left = edges.contains(&(at(0), at(1)));
            let out = if (self.purpose == Use::Raise) == is_left {
                -1.0
            } else {
                1.0
            };
            let normal = |i: usize| {
                let along = points[at(i + 1)] - points[at(i)];
                along.perp().normalize() * out
            };
            let normals: Vec<DVec2> = (0..count).map(normal).collect();
            let shared = |i: usize, own: usize| {
                let (a, b) = (normals[(i + count - 1) % count], normals[i % count]);
                let n = if a.dot(b) >= SMOOTH_COS {
                    (a + b).normalize()
                } else {
                    normals[own]
                };
                self.place.turn(n.extend(0.0))
            };
            for i in 0..count {
                let (mut a, mut b) = (at(i), at(i + 1));
                let (mut n, mut m) = (shared(i, i), shared(i + 1, i));
                if !is_left {
                    (a, b) = (b, a);
                    (n, m) = (m, n);
                }
                if !edges.contains(&(a, b)) {
                    return None;
                }
                let [a0, b0] = [a, b].map(|i| near.ring[i]);
                let [a1, b1] = [a, b].map(|i| far[i]);
                given.push(!up, [a0, b0, b1], [n, m, m], label);
                given.push(!up, [a0, b1, a1], [n, m, n], label);
            }
            start += count;
        }
        Some(kept)
    }

    /// What is put on has the look of the part, and what is cut in that of the face there,
    /// if none is given.
    fn label(&self, own: Option<u32>, face: u32) -> u32 {
        let other = if self.purpose == Use::Cut { face } else { 0 };
        own.unwrap_or(other)
    }

    /// Divide the triangles of a flat face along the letters, and take out those inside
    /// unless they are only painted. Also returns where the new ones start.
    fn cut(
        &self,
        mesh: &mut Indexed,
        face: Face,
        label: Option<u32>,
        cell: f64,
    ) -> Option<(Cut, usize)> {
        let letters: Vec<DVec2> = self.points().collect();
        let (low, high) = self.letters.bounds();
        let flat = cell * FLAT / self.place.scale;
        let side = if face.up { 1.0 } else { -1.0 };
        let local: Vec<Vec3> = mesh
            .positions
            .iter()
            .map(|p| self.place.enter(*p))
            .collect();
        let corner = |v: u32| local[v as usize].truncate();
        let is_near = |t: &[u32; 3]| {
            let [a, b, c] = t.map(corner);
            let level = |v: &u32| (local[*v as usize].z - face.height).abs() <= flat;
            a.min(b).min(c).cmple(high).all()
                && a.max(b).max(c).cmpge(low).all()
                && t.iter().all(level)
                && (b - a).perp_dot(c - a) * side > 0.0
        };
        let (mut patch, mut rest) = (Vec::new(), Indexed::default());
        for (t, label) in mesh.triangles.iter().zip(&mesh.labels) {
            if is_near(t) {
                patch.push((*t, *label));
            } else {
                rest.triangles.push(*t);
                rest.labels.push(*label);
            }
        }

        // Its border, and borders between looks, stay.
        let mut sides: HashMap<(u32, u32), u32> = HashMap::new();
        for ([a, b, c], label) in &patch {
            for edge in [(*a, *b), (*b, *c), (*c, *a)] {
                if sides.insert(edge, *label).is_some() {
                    return None;
                }
            }
        }
        let mut numbers: HashMap<u32, usize> = HashMap::new();
        let mut vertices: Vec<u32> = Vec::new();
        let mut edges: Vec<[usize; 2]> = Vec::new();
        for ([a, b, c], label) in &patch {
            for (from, to) in [(*a, *b), (*b, *c), (*c, *a)] {
                let beyond = sides.get(&(to, from));
                if beyond == Some(label) || (beyond.is_some() && from > to) {
                    continue;
                }
                edges.push([from, to].map(|v| {
                    *numbers.entry(v).or_insert_with(|| {
                        vertices.push(v);
                        vertices.len() - 1
                    })
                }));
            }
        }
        let first = vertices.len();
        let mut points: Vec<DVec2> = vertices.iter().map(|v| corner(*v)).collect();
        points.extend(&letters);
        let start = mesh.positions.len() as u32;
        let place = |p: &DVec2| self.place.out(p.extend(face.height));
        vertices.extend(start..start + letters.len() as u32);
        let mut count = first;
        for outline in self.letters.letters.iter().flat_map(|l| &l.outlines) {
            let n = outline.points().len();
            edges.extend((0..n).map(|i| [count + i, count + (i + 1) % n]));
            count += n;
        }

        let triangles = triangulate(&points, edges.into_iter())?;
        let area = |[a, b, c]: [DVec2; 3]| (b - a).perp_dot(c - a).abs() * 0.5;
        let patches: Vec<([DVec2; 3], u32)> =
            patch.iter().map(|(t, l)| (t.map(corner), *l)).collect();
        let (mut whole, mut written) = (0.0, 0.0);
        let mut inside = Vec::new();
        let from = rest.triangles.len();
        for t in triangles {
            let corners = t.map(|i| points[i]);
            let center = (corners[0] + corners[1] + corners[2]) / 3.0;
            let below = patches.iter().find(|(p, _)| holds(p, center));
            let in_letter = self.letters.distance(center) < 0.0;
            let Some((_, under)) = below else {
                if in_letter {
                    return None;
                }
                continue;
            };
            whole += area(corners);
            if in_letter {
                if t.iter().any(|i| *i < first) {
                    return None;
                }
                written += area(corners);
                inside.push((t.map(|i| i - first), *under));
                if self.purpose != Use::Paint {
                    continue;
                }
            }
            let t = if face.up { t } else { [t[0], t[2], t[1]] };
            rest.triangles.push(t.map(|i| vertices[i]));
            rest.labels.push(if in_letter { label? } else { *under });
        }
        let is = |sum: f64, wanted: f64| (sum - wanted).abs() <= wanted * SAME_AREA;
        let wanted: f64 = patches.iter().map(|(t, _)| area(*t)).sum();
        if !is(whole, wanted) || !is(written, self.letters.area()) {
            return None;
        }
        mesh.positions.extend(letters.iter().map(place));
        (mesh.triangles, mesh.labels) = (rest.triangles, rest.labels);
        let ring = vertices.split_off(first);
        Some((Cut { inside, ring }, from))
    }
}

/// Whether a point is in a triangle or on its border, whichever way that goes round.
fn holds([a, b, c]: &[DVec2; 3], p: DVec2) -> bool {
    let whole = (*b - *a).perp_dot(*c - *a);
    let share = |a: DVec2, b: DVec2| (b - a).perp_dot(p - a) / whole;
    share(*a, *b) >= -1e-9 && share(*b, *c) >= -1e-9 && share(*c, *a) >= -1e-9
}

fn drop_unused(mesh: &mut Indexed) {
    let mut numbers = vec![u32::MAX; mesh.positions.len()];
    let mut positions = Vec::with_capacity(numbers.len());
    for v in mesh.triangles.iter_mut().flatten() {
        let number = &mut numbers[*v as usize];
        if *number == u32::MAX {
            *number = positions.len() as u32;
            positions.push(mesh.positions[*v as usize]);
        }
        *v = *number;
    }
    mesh.positions = positions;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_along_a_line_are_found() {
        let slab = |low: f64, high: f64| move |z: f64| (low - z).max(z - high);
        let heights = |low, high| -> Option<Vec<(f64, bool)>> {
            let found = crossings(&slab(low, high), 1.0, 1e-7)?;
            Some(found.iter().map(|f| (f.height, f.up)).collect())
        };
        let is = |low, high, wanted: &[(f64, bool)]| {
            let found = heights(low, high).unwrap();
            assert_eq!(found.len(), wanted.len(), "{low} {high}");
            for (a, b) in found.iter().zip(wanted) {
                assert!((a.0 - b.0).abs() < 1e-6 && a.1 == b.1, "{a:?} {b:?}");
            }
        };
        is(-5.0, 0.25, &[(0.25, true)]);
        is(-0.25, 5.0, &[(-0.25, false)]);
        is(-0.5, 0.5, &[(0.5, true), (-0.5, false)]);
        // Ends on a surface.
        is(-5.0, 1.0, &[(1.0, true)]);
        is(-5.0, -1.0, &[(-1.0, true)]);
        is(-5.0, 5.0, &[]);
    }
}
