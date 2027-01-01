//! Areas of a part with a look of their own.

use std::collections::HashMap;

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;
use serde::{Deserialize, Serialize};

use crate::analyze::analyze_indexed;
use crate::local::Local;
use crate::pattern::{self, Pattern};
use crate::shape::normal;
use crate::{Indexed, Shape, Vec3};

/// What counts as on the border of an area, in grid cells.
const BORDER: f64 = 0.01;
/// Borders closer to a corner of a triangle than this, as a share of the side and of a grid
/// cell, go through it.
const CLOSE: f64 = 0.02;
const MOST_ROUNDS: usize = 8;
/// Difference in size up to which areas are reported together, in grid cells.
const ALIKE: f64 = 0.05;
/// So many areas of the same size are reported one by one.
const FEW: usize = 2;
/// Of more areas than this, the places are left out.
const MOST_LISTED: usize = 100;
/// How far areas may be from where even steps would put them, in grid cells.
const PLACED: f64 = 0.1;
/// How far from a plane a flat area may be, as a share of its extent.
const FLAT: f64 = 1e-5;
/// Width of what may only be a strip along an edge where an area ends, in grid cells.
const STRIP: f64 = 0.06;

/// Look of the surface that a shape covers, as far as it differs from that of the part.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub color: [f32; 4],
    pub metallic: Option<f32>,
    pub roughness: Option<f32>,
    pub emissive: [f32; 3],
}

/// Look given to a shape, and where in the recipe.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Paint {
    pub look: Look,
    pub path: String,
}

/// Surface of a part with a look of its own: whatever is in or on a shape.
pub(crate) struct Area {
    pub shape: Shape,
    /// Counts only what is on the surface of the shape, not what is inside.
    pub skin: bool,
    /// It only colors, so it can be as small as it likes.
    pub free: bool,
    pub paint: Paint,
}

impl Area {
    fn distance(&self, p: Vec3) -> f64 {
        let distance = self.shape.distance(p);
        if self.skin {
            distance.abs()
        } else {
            distance
        }
    }
}

/// What a color covers in the finished part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorReport {
    /// Shape in the part's recipe that has the color. Those that cover areas of the same size
    /// are together, as in `paint[0-3], paint[5]`.
    pub shape: String,
    /// Size of the box around each of them, if there are several. For a single shape it is
    /// that of each of its areas, if those are alike, and so are the places below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub each: Option<[f64; 3]>,
    /// Center of each of those boxes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub centers: Vec<[f64; 3]>,
    /// Length and width of each, for flat areas that do not lie along the axes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flat: Option<[f64; 2]>,
    /// Middle of the two short sides of each of those.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ends: Vec<[[f64; 3]; 2]>,
    /// Where they are, instead of `centers` or `ends`, if they are in even steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<Pattern>,
    /// Separate areas of each, left out if there is one.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub pieces: usize,
    /// Lowest corner of the box around them.
    pub min: [f64; 3],
    /// Highest corner of the box around them.
    pub max: [f64; 3],
    /// Their surface in square meters.
    pub area: f64,
}

fn one() -> usize {
    1
}

fn is_one(count: &usize) -> bool {
    *count == 1
}

/// Divide triangles along the borders of areas and label them. Later areas cover earlier
/// ones. Returns the looks, label 1 being the first, what is seen of the areas, and where
/// there are areas that cover nothing.
pub(crate) fn apply(
    mesh: &mut Indexed,
    solid: &Shape,
    areas: &[Area],
    cell: f64,
) -> (Vec<Look>, Vec<ColorReport>, Vec<String>) {
    // Copies of one shape share a path, and only one of them has to be seen.
    let mut paints: Vec<&Paint> = Vec::new();
    // Pieces of the solid with a color of their own are where they were put.
    let mut marks: Vec<bool> = Vec::new();
    mesh.labels = vec![0; mesh.triangles.len()];
    let mut settled = Vec::new();
    for area in areas {
        let known = paints.iter().position(|paint| **paint == area.paint);
        let label = known.unwrap_or_else(|| {
            paints.push(&area.paint);
            marks.push(area.skin || area.free);
            paints.len() - 1
        });
        let mut work = Work {
            mesh,
            solid: Local::whole(solid),
            area,
            cell,
            values: Vec::new(),
            settled: &mut settled,
        };
        work.cover(label as u32 + 1);
    }
    let (seen, unseen) = reports(mesh, &paints, &marks);
    let seen = together(seen, cell);
    let mut looks: Vec<Look> = Vec::new();
    let mut labels = vec![0];
    for paint in paints {
        let known = looks.iter().position(|look| *look == paint.look);
        labels.push(
            known.unwrap_or_else(|| {
                looks.push(paint.look.clone());
                looks.len() - 1
            }) as u32
                + 1,
        );
    }
    for label in &mut mesh.labels {
        *label = labels[*label as usize];
    }
    (looks, seen, unseen)
}

/// Measure what paints cover, label 1 being the first.
pub(crate) fn measure(mesh: &Indexed, paints: &[&Paint], cell: f64) -> Vec<ColorReport> {
    let (seen, _) = reports(mesh, paints, &vec![true; paints.len()]);
    together(seen, cell)
}

/// Measure what each paint covers, if it is one of the `marks`, and find those that cover
/// nothing.
fn reports(mesh: &Indexed, paints: &[&Paint], marks: &[bool]) -> (Vec<Seen>, Vec<String>) {
    let mut groups: Vec<Indexed> = vec![Indexed::default(); paints.len()];
    let mut ids: HashMap<(u32, u32), u32> = HashMap::new();
    for (t, label) in mesh.triangles.iter().zip(&mesh.labels) {
        let Some(group) = label.checked_sub(1).map(|i| &mut groups[i as usize]) else {
            continue;
        };
        let t = t.map(|v| {
            *ids.entry((*label, v)).or_insert_with(|| {
                group.positions.push(mesh.positions[v as usize]);
                group.positions.len() as u32 - 1
            })
        });
        group.triangles.push(t);
    }
    let (mut seen, mut unseen) = (Vec::new(), Vec::new());
    for ((group, paint), mark) in groups.iter().zip(paints).zip(marks) {
        if group.triangles.is_empty() {
            unseen.push(paint.path.clone());
            continue;
        }
        if !mark {
            continue;
        }
        let measured = analyze_indexed(group);
        let report = ColorReport {
            shape: match paint.path.split_once("].") {
                Some((_, inside)) => inside.into(),
                None => paint.path.clone(),
            },
            each: None,
            centers: Vec::new(),
            flat: None,
            ends: Vec::new(),
            pattern: None,
            pieces: measured.shells,
            min: measured.min,
            max: measured.max,
            area: measured.area,
        };
        let pieces = if measured.shells == 1 {
            Vec::new()
        } else {
            let boxed = |piece: Indexed| {
                let measured = analyze_indexed(&piece);
                let report = ColorReport {
                    pieces: 1,
                    min: measured.min,
                    max: measured.max,
                    area: measured.area,
                    ..report.clone()
                };
                let flat = flat(&piece);
                Seen {
                    report,
                    flat,
                    pieces: Vec::new(),
                }
            };
            split(group).into_iter().map(boxed).collect()
        };
        let flat = flat(group).filter(|_| pieces.is_empty());
        seen.push(Seen {
            report,
            flat,
            pieces,
        });
    }
    (seen, unseen)
}

/// What is seen of one paint.
struct Seen {
    report: ColorReport,
    /// If it is one flat area.
    flat: Option<Flat>,
    /// Its separate areas, if there are several.
    pieces: Vec<Seen>,
}

/// Take a mesh apart into pieces that share no vertex, in the order of their triangles.
fn split(mesh: &Indexed) -> Vec<Indexed> {
    let mut roots: Vec<usize> = (0..mesh.positions.len()).collect();
    fn root(roots: &mut [usize], mut v: usize) -> usize {
        while roots[v] != v {
            roots[v] = roots[roots[v]];
            v = roots[v];
        }
        v
    }
    for [a, b, c] in &mesh.triangles {
        for other in [b, c] {
            let (a, b) = (
                root(&mut roots, *a as usize),
                root(&mut roots, *other as usize),
            );
            roots[b] = a;
        }
    }
    let mut pieces: Vec<Indexed> = Vec::new();
    let mut known: HashMap<usize, usize> = HashMap::new();
    let mut ids: HashMap<u32, u32> = HashMap::new();
    for t in &mesh.triangles {
        let piece = *known
            .entry(root(&mut roots, t[0] as usize))
            .or_insert_with(|| {
                pieces.push(Indexed::default());
                pieces.len() - 1
            });
        let piece = &mut pieces[piece];
        let t = t.map(|v| {
            *ids.entry(v).or_insert_with(|| {
                piece.positions.push(mesh.positions[v as usize]);
                piece.positions.len() as u32 - 1
            })
        });
        piece.triangles.push(t);
    }
    pieces
}

impl Seen {
    fn size(&self) -> Vec3 {
        Vec3::from(self.report.max) - Vec3::from(self.report.min)
    }
}

/// The smallest rectangle around a flat area.
struct Flat {
    /// Length and width.
    size: [f64; 2],
    /// Middle of the short sides.
    ends: [Vec3; 2],
}

/// The rectangle around a mesh, if that is flat.
fn flat(mesh: &Indexed) -> Option<Flat> {
    let across = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
        (b - a).cross(c - a)
    };
    let sum: Vec3 = mesh.triangles.iter().map(across).sum();
    let normal = sum.unit();
    let start = *mesh.positions.first()?;
    let extent = mesh.positions.iter().map(|p| p.distance(start));
    let extent = extent.fold(0.0, f64::max);
    let mut heights = mesh.positions.iter().map(|p| (*p - start).dot(normal));
    if !normal.is_finite() || heights.any(|height| height.abs() > extent * FLAT) {
        return None;
    }
    let u = normal.any_orthonormal_vector();
    let v = normal.cross(u);
    let points = mesh.positions.iter().map(|p| *p - start);
    let hull = hull(points.map(|p| [p.dot(u), p.dot(v)]).collect());
    let sides = (0..hull.len()).map(|i| (hull[i], hull[(i + 1) % hull.len()]));
    let around = sides.filter_map(|([ax, ay], [bx, by])| {
        let length = (bx - ax).hypot(by - ay);
        if length <= extent * 1e-6 {
            return None;
        }
        let along = [(bx - ax) / length, (by - ay) / length];
        let range = |[x, y]: [f64; 2]| {
            let start = (f64::INFINITY, f64::NEG_INFINITY);
            let at = hull.iter().map(|p| p[0] * x + p[1] * y);
            at.fold(start, |(low, high), at| (low.min(at), high.max(at)))
        };
        let side = [-along[1], along[0]];
        Some((along, range(along), side, range(side)))
    });
    let surface = |r: &(f64, f64), s: &(f64, f64)| (r.1 - r.0) * (s.1 - s.0);
    let (along, reach, side, width) =
        around.min_by(|a, b| surface(&a.1, &a.3).total_cmp(&surface(&b.1, &b.3)))?;
    let (long, short) = if reach.1 - reach.0 >= width.1 - width.0 {
        ((along, reach), (side, width))
    } else {
        ((side, width), (along, reach))
    };
    let middle = (short.1 .0 + short.1 .1) * 0.5;
    let place = |at: f64| {
        let of = |axis: usize| long.0[axis] * at + short.0[axis] * middle;
        start + u * of(0) + v * of(1)
    };
    Some(Flat {
        size: [long, short].map(|(_, (low, high))| high - low),
        ends: [place(long.1 .0), place(long.1 .1)],
    })
}

/// Corners around points in a plane, in order.
fn hull(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let half = |points: &mut dyn Iterator<Item = &[f64; 2]>| {
        let mut out: Vec<[f64; 2]> = Vec::new();
        for p in points {
            while let [.., a, b] = out[..] {
                if (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]) > 0.0 {
                    break;
                }
                out.pop();
            }
            out.push(*p);
        }
        out.pop();
        out
    };
    let mut out = half(&mut points.iter());
    out.extend(half(&mut points.iter().rev()));
    out
}

/// Report marks of the same size as one, such as the many of a scale.
fn together(seen: Vec<Seen>, cell: f64) -> Vec<ColorReport> {
    let near = |a: Vec3, b: Vec3| (a - b).abs().max_element() < cell * ALIKE;
    let alike = |a: &Seen, b: &Seen| {
        let turned = a.flat.as_ref().zip(b.flat.as_ref()).is_some_and(|(a, b)| {
            let off = [0, 1].map(|i| (a.size[i] - b.size[i]).abs());
            off[0].max(off[1]) < cell * ALIKE
        });
        a.report.pieces == b.report.pieces && (turned || near(a.size(), b.size()))
    };
    let mut groups: Vec<Vec<Seen>> = Vec::new();
    for one in seen {
        match groups.iter_mut().find(|group| alike(&group[0], &one)) {
            Some(group) => group.push(one),
            None => groups.push(vec![one]),
        }
    }
    // Digits beyond what the grid can tell only cost the reader time.
    let unit = 10f64.powf((cell * ALIKE).log10().floor());
    let short = |p: Vec3| p.to_array().map(|v| (v / unit).round() * unit);
    let tidy = |mut pattern: Pattern| {
        let turn = pattern.turn.iter_mut().map(|turn| &mut turn.center);
        for p in pattern.first.iter_mut().chain(turn) {
            *p = short((*p).into());
        }
        pattern
    };
    // The box does not tell the size of what does not lie along the axes.
    let describe = |group: &[Seen], report: &mut ColorReport| {
        let listed = group.len() <= MOST_LISTED;
        let straight = |one: &Seen| {
            one.flat.as_ref().is_none_or(|flat| {
                let mut size = one.size().to_array();
                size.sort_by(f64::total_cmp);
                let off = [size[2] - flat.size[0], size[1] - flat.size[1]];
                off[0].abs().max(off[1].abs()) < cell * ALIKE
            })
        };
        let same = group.iter().all(|one| near(one.size(), group[0].size()));
        if same && group.iter().all(straight) {
            if group.len() > 1 {
                report.each = Some(group[0].size().to_array());
                let center = |one: &Seen| {
                    vec![(Vec3::from(one.report.min) + Vec3::from(one.report.max)) * 0.5]
                };
                let centers: Vec<_> = group.iter().map(center).collect();
                report.pattern = pattern::find(&centers, cell * PLACED).map(tidy);
                if report.pattern.is_none() && listed {
                    report.centers = centers.iter().map(|center| short(center[0])).collect();
                }
            }
            return;
        }
        report.flat = group[0].flat.as_ref().map(|flat| flat.size);
        let flats = group.iter().filter_map(|one| one.flat.as_ref());
        let ends: Vec<_> = flats.map(|flat| flat.ends.to_vec()).collect();
        report.pattern = pattern::find(&ends, cell * PLACED).map(tidy);
        if report.pattern.is_none() && listed {
            report.ends = ends.iter().map(|e| [short(e[0]), short(e[1])]).collect();
        }
    };
    let join = |group: Vec<Seen>| {
        if group.len() <= FEW {
            let alone = |one: Seen| {
                let mut report = one.report.clone();
                let pieces = &one.pieces;
                if !pieces.is_empty() && pieces.iter().all(|piece| alike(&pieces[0], piece)) {
                    describe(pieces, &mut report);
                } else {
                    describe(&[one], &mut report);
                }
                report
            };
            return group.into_iter().map(alone).collect();
        }
        let corners = |corner: fn(&ColorReport) -> [f64; 3], pick: fn(Vec3, Vec3) -> Vec3| {
            let corners = group.iter().map(|one| Vec3::from(corner(&one.report)));
            corners.reduce(pick).unwrap_or_default().to_array()
        };
        let mut report = ColorReport {
            shape: names(group.iter().map(|one| one.report.shape.as_str())),
            min: corners(|r| r.min, Vec3::min),
            max: corners(|r| r.max, Vec3::max),
            area: group.iter().map(|one| one.report.area).sum(),
            ..group[0].report.clone()
        };
        describe(&group, &mut report);
        vec![report]
    };
    groups.into_iter().flat_map(join).collect()
}

/// List paths, with runs of numbers at the end as in `paint[0-3]`.
fn names<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    let split = |path: &'a str| {
        let (start, number) = path.strip_suffix(']')?.rsplit_once('[')?;
        Some((start, number.parse::<usize>().ok()?))
    };
    let mut runs: Vec<(&str, Option<(usize, usize)>)> = Vec::new();
    for path in paths {
        let Some((start, number)) = split(path) else {
            runs.push((path, None));
            continue;
        };
        match runs.last_mut() {
            Some((known, Some((_, last)))) if *known == start && *last + 1 == number => {
                *last = number;
            }
            _ => runs.push((start, Some((number, number)))),
        }
    }
    let runs = runs.into_iter().map(|(start, run)| match run {
        None => start.to_string(),
        Some((first, last)) if first == last => format!("{start}[{first}]"),
        Some((first, last)) => format!("{start}[{first}-{last}]"),
    });
    runs.collect::<Vec<_>>().join(", ")
}

struct Work<'a> {
    mesh: &'a mut Indexed,
    solid: Local<'a>,
    area: &'a Area,
    cell: f64,
    /// For each vertex, positive outside of the area.
    values: Vec<f64>,
    /// The closest point on the exact surface for each vertex, the same for all areas.
    settled: &'a mut Vec<Vec3>,
}

type Edge = (u32, u32);

enum Crossing {
    /// So close to the end inside that it goes through that.
    AtInner,
    Between(Vec3),
    AtOuter(u32),
}

fn edges([a, b, c]: [u32; 3]) -> [Edge; 3] {
    [(a, b), (b, c), (c, a)].map(|(a, b)| (a.min(b), a.max(b)))
}

impl Work<'_> {
    /// The closest point on the exact surface, for one that is nearly on it.
    fn settle(&self, p: Vec3) -> Vec3 {
        self.settle_on(&self.solid.within(p, self.cell * 0.01).0, p)
    }

    /// The same, with a solid reduced to a ball around `p`.
    fn settle_on(&self, solid: &Local<'_>, p: Vec3) -> Vec3 {
        let distance = solid.distance(p);
        if distance.abs() < self.cell * 1e-6 || distance.abs() > self.cell {
            return p;
        }
        p - solid.normal(p, self.cell * 1e-3) * distance
    }

    fn value(&self, p: Vec3) -> f64 {
        self.height(self.settle(p))
    }

    /// The value at a point that is on the exact surface.
    fn height(&self, p: Vec3) -> f64 {
        self.area.distance(p) - self.cell * BORDER
    }

    fn at(&self, v: u32) -> Vec3 {
        self.mesh.positions[v as usize]
    }

    fn cover(&mut self, label: u32) {
        let new = &self.mesh.positions[self.settled.len()..];
        let new = parallel_map(new, |p| self.settle(*p));
        self.settled.extend(new);
        self.values = parallel_map(self.settled, |p| self.height(*p));
        // Small marks need smaller triangles than the solid does.
        let mut target = self.cell * 0.4;
        if self.area.free {
            let small = self.area.shape.smallest_feature() * 0.4;
            target = target.min(small.max(self.cell * 0.05));
        }
        for _ in 0..MOST_ROUNDS {
            if !self.refine(target) {
                break;
            }
        }
        self.cut(label);
    }

    /// Whether a triangle in the area is only a strip around an edge of the solid, where the
    /// area ends.
    fn is_strip(&self, t: [u32; 3]) -> bool {
        let corners = t.map(|v| self.at(v));
        let distance = |p: Vec3| self.area.shape.distance(p);
        let width = self.cell * STRIP;
        if corners.iter().any(|p| distance(*p).abs() > width) {
            return false;
        }
        let center = corners.into_iter().sum::<Vec3>() / 3.0;
        let face = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
        let face = face.unit_or(Vec3::ZERO);
        // Toward the middle of the area: that is the surface of the shape for a skin.
        let toward = |from: Vec3| {
            let out = normal(distance, from, self.cell * 1e-3);
            let side = if self.area.skin {
                distance(from).signum()
            } else {
                1.0
            };
            out * -side
        };
        let way = toward(center);
        let along = way - face * way.dot(face);
        if along.size() < 0.7 {
            // The area lies on the surface here.
            return false;
        }
        // The surface goes on that way under a mark, but not beyond an edge.
        let ahead = center + along.unit_or(Vec3::ZERO) * (width * 3.0);
        self.solid.distance(ahead).abs() > width
    }

    /// Edges of triangles that `wanted` picks, each once. Only asks for those that `may` be.
    fn edges(&self, may: impl Fn(Edge) -> bool, wanted: impl Fn(Edge) -> bool + Sync) -> Vec<Edge> {
        let all = self.mesh.triangles.iter().flat_map(|t| edges(*t));
        let mut all: Vec<Edge> = all.filter(|edge| may(*edge)).collect();
        all.sort_unstable();
        all.dedup();
        let wanted = parallel_map(&all, |edge| wanted(*edge));
        let mut wanted = wanted.into_iter();
        all.retain(|_| wanted.next().unwrap_or(false));
        all
    }

    /// Halve long edges near the border. Returns whether there were any.
    fn refine(&mut self, target: f64) -> bool {
        let values = |(a, b): Edge| (self.values[a as usize], self.values[b as usize]);
        let length = |(a, b): Edge| self.at(a).distance(self.at(b));
        let may = |edge: Edge| {
            let (va, vb) = values(edge);
            if self.area.free {
                let length = length(edge);
                length > target && va.abs().min(vb.abs()) <= length * 1.25
            } else {
                (va > 0.0) != (vb > 0.0) && length(edge) > target
            }
        };
        let long = self.edges(may, |(a, b)| {
            let (pa, pb) = (self.at(a), self.at(b));
            let (va, vb) = values((a, b));
            if !self.area.free {
                // A sharp edge between two shapes needs no more than it has.
                let (near, far) = if va > 0.0 { (pb, pa) } else { (pa, pb) };
                return self.value(near.lerp(far, CLOSE)) <= 0.0;
            }
            let reach = pa.distance(pb) * 0.75;
            let middle = self.value(pa.lerp(pb, 0.5));
            middle.abs() < reach && va.max(vb).max(middle) > 0.0
        });
        if long.is_empty() {
            return false;
        }
        let middles = parallel_map(&long, |(a, b)| {
            let p = self.settle(self.at(*a).lerp(self.at(*b), 0.5));
            let settled = self.settle(p);
            (p, settled, self.height(settled))
        });
        let mut added: HashMap<Edge, u32> = HashMap::new();
        // Looking up only edges between such vertices saves most of the time.
        let mut ends = vec![false; self.mesh.positions.len()];
        for (a, b) in &long {
            ends[*a as usize] = true;
            ends[*b as usize] = true;
        }
        for (edge, (p, settled, value)) in long.into_iter().zip(middles) {
            added.insert(edge, self.mesh.positions.len() as u32);
            self.mesh.positions.push(p);
            self.settled.push(settled);
            self.values.push(value);
        }
        let old = std::mem::take(&mut self.mesh.triangles);
        let labels = std::mem::take(&mut self.mesh.labels);
        for (t, label) in old.into_iter().zip(labels) {
            if t.iter().filter(|v| ends[**v as usize]).count() < 2 {
                self.add(t, label);
                continue;
            }
            let halves = edges(t).map(|edge| added.get(&edge).copied());
            // Turn it so that the first edge is halved, and the last one is not, if any.
            let turn = (0..3).find(|i| halves[*i].is_some() && halves[(i + 2) % 3].is_none());
            let turn = turn.unwrap_or(0);
            let [a, b, c] = [0, 1, 2].map(|i| t[(turn + i) % 3]);
            match [0, 1, 2].map(|i| halves[(turn + i) % 3]) {
                [Some(ab), Some(bc), Some(ca)] => {
                    self.add([a, ab, ca], label);
                    self.add([ab, b, bc], label);
                    self.add([ca, bc, c], label);
                    self.add([ab, bc, ca], label);
                }
                [Some(ab), Some(bc), None] => {
                    self.add([ab, b, bc], label);
                    if self.at(a).distance(self.at(bc)) < self.at(ab).distance(self.at(c)) {
                        self.add([a, ab, bc], label);
                        self.add([a, bc, c], label);
                    } else {
                        self.add([a, ab, c], label);
                        self.add([ab, bc, c], label);
                    }
                }
                [Some(ab), None, _] => {
                    self.add([a, ab, c], label);
                    self.add([ab, b, c], label);
                }
                _ => self.add(t, label),
            }
        }
        true
    }

    fn add(&mut self, triangle: [u32; 3], label: u32) {
        self.mesh.triangles.push(triangle);
        self.mesh.labels.push(label);
    }

    /// Where the border crosses an edge that has one end inside.
    fn crossing(&self, (a, b): Edge) -> Crossing {
        let outer = if self.values[a as usize] > 0.0 { a } else { b };
        let (near, far) = (self.at(if outer == a { b } else { a }), self.at(outer));
        let (mut low, mut high) = (0.0, 1.0);
        let reach = near.distance(far) * 0.5 + self.cell * 0.01;
        let solid = self.solid.within(near.lerp(far, 0.5), reach).0;
        for _ in 0..24 {
            let middle = (low + high) * 0.5;
            if self.height(self.settle_on(&solid, near.lerp(far, middle))) > 0.0 {
                high = middle;
            } else {
                low = middle;
            }
        }
        // Points any closer than this would end up in the same place after a few areas.
        let close = (self.cell * CLOSE / near.distance(far)).max(CLOSE);
        if low <= close {
            Crossing::AtInner
        } else if low >= 1.0 - close {
            Crossing::AtOuter(outer)
        } else {
            Crossing::Between(near.lerp(far, low))
        }
    }

    /// Divide triangles along the border and label those inside.
    fn cut(&mut self, label: u32) {
        let outside = |work: &Self, v: u32| work.values[v as usize] > 0.0;
        let (crossing, places) = loop {
            let crossing = self.edges(|(a, b)| outside(self, a) != outside(self, b), |_| true);
            let places = parallel_map(&crossing, |edge| self.crossing(*edge));
            // Move the border to vertices that it nearly goes through.
            let mut moved = false;
            for place in &places {
                if let Crossing::AtOuter(v) = place {
                    self.values[*v as usize] = 0.0;
                    moved = true;
                }
            }
            if !moved {
                break (crossing, places);
            }
        };
        let mut cuts: HashMap<Edge, u32> = HashMap::new();
        for (edge, place) in crossing.into_iter().zip(places) {
            if let Crossing::Between(place) = place {
                cuts.insert(edge, self.mesh.positions.len() as u32);
                self.mesh.positions.push(place);
            }
        }
        let whole = parallel_map(&self.mesh.triangles, |t| {
            !t.iter().any(|v| outside(self, *v)) && self.is_inside(*t)
        });
        let old = std::mem::take(&mut self.mesh.triangles);
        let labels = std::mem::take(&mut self.mesh.labels);
        // What was there before, for each of the new triangles.
        let (mut below, mut last) = (Vec::new(), 0);
        for ((t, before), inside) in old.into_iter().zip(labels).zip(whole) {
            below.resize(self.mesh.labels.len(), last);
            last = before;
            let out = t.map(|v| outside(self, v));
            let count = out.iter().filter(|out| **out).count();
            if count == 0 || count == 3 {
                self.add(t, if inside { label } else { before });
                continue;
            }
            // The corner that is on a side of its own.
            let lone = (0..3).find(|i| out[*i] == (count == 1)).unwrap_or(0);
            let [a, b, c] = [0, 1, 2].map(|i| t[(lone + i) % 3]);
            let lone_is_in = count == 2;
            let [on_ab, _, on_ca] = edges([a, b, c]).map(|edge| cuts.get(&edge).copied());
            let (here, there) = if lone_is_in {
                (label, before)
            } else {
                (before, label)
            };
            match (on_ab, on_ca) {
                (Some(p), Some(q)) => {
                    if let Some(tip) = self.tip([a, b, c], p, q, lone_is_in) {
                        let x = self.mesh.positions.len() as u32;
                        self.mesh.positions.push(tip);
                        self.add([a, p, x], here);
                        self.add([a, x, q], here);
                        self.add([p, b, x], there);
                        self.add([b, c, x], there);
                        self.add([c, q, x], there);
                    } else {
                        self.add([a, p, q], here);
                        if self.at(p).distance(self.at(c)) < self.at(b).distance(self.at(q)) {
                            self.add([p, b, c], there);
                            self.add([p, c, q], there);
                        } else {
                            self.add([p, b, q], there);
                            self.add([b, c, q], there);
                        }
                    }
                }
                // The border runs through a corner that is inside.
                (Some(p), None) => {
                    self.add([a, p, c], before);
                    self.add([p, b, c], if lone_is_in { before } else { label });
                }
                (None, Some(q)) => {
                    self.add([a, b, q], before);
                    self.add([b, c, q], if lone_is_in { before } else { label });
                }
                (None, None) => self.add(t, before),
            }
        }
        below.resize(self.mesh.labels.len(), last);
        let new = self.mesh.triangles.iter().zip(&self.mesh.labels);
        let new: Vec<([u32; 3], bool)> = new.map(|(t, now)| (*t, *now == label)).collect();
        let strips = parallel_map(&new, |(t, new)| *new && self.is_strip(*t));
        for (i, strip) in strips.into_iter().enumerate() {
            if strip {
                self.mesh.labels[i] = below[i];
            }
        }
    }

    /// Whether a triangle with all corners in or on the area is inside. It could be the
    /// neighbor of an area that it only touches.
    fn is_inside(&self, t: [u32; 3]) -> bool {
        let border = -2.0 * self.cell * BORDER;
        let touches = |v: &u32| self.area.skin || self.values[*v as usize] > border;
        if !t.iter().all(touches) {
            return true;
        }
        let center = t.iter().map(|v| self.at(*v)).sum::<Vec3>() / 3.0;
        self.value(center) <= 0.0
    }

    /// Corner of the border between the places where it enters and leaves a triangle.
    fn tip(&self, t: [u32; 3], p: u32, q: u32, lone_is_in: bool) -> Option<Vec3> {
        let [a, b, c] = t.map(|v| self.at(v));
        let (p, q) = (self.at(p), self.at(q));
        let face = (b - a).cross(c - a).unit_or(Vec3::ZERO);
        let across = |place: Vec3, end: Vec3| {
            // Look from just outside, as areas can end flush with the surface.
            let out = if lone_is_in { end } else { a };
            let from = place + (out - place).unit_or(Vec3::ZERO) * (self.cell * BORDER * 2.0);
            let n = normal(|p| self.area.distance(p), from, self.cell * 1e-3);
            (n - face * n.dot(face)).unit_or(Vec3::ZERO)
        };
        let (n, m) = (across(p, b), across(q, c));
        let turn = n.cross(m).dot(face);
        if turn.abs() < 0.2 {
            return None;
        }
        // Where the lines through both places meet.
        let along = face.cross(n);
        let tip = p + along * ((q - p).dot(m) / along.dot(m));
        let area = |a: Vec3, b: Vec3| (b - a).cross(tip - a).dot(face);
        let whole = (b - a).cross(c - a).dot(face);
        let inside = [area(a, b), area(b, c), area(c, a)];
        let inside = inside.iter().all(|part| *part > whole * 0.03);
        (inside && self.value(tip).abs() < self.cell * 0.1).then_some(tip)
    }
}
