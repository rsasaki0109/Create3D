//! Measures gaps between parts, walls, and how much a vessel holds.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use c3d_animation::Clip;
use c3d_core::math::{DMat4, DVec3};
use c3d_core::parallel::parallel_map;
use c3d_solid::MeshField;
use serde::Serialize;

use crate::cloud::{Cloud, Search};
use crate::error::{ProjectError, ProjectResult};
use crate::interference::{motions, steps, Body};
use crate::Project;

/// Columns along the longer horizontal side when filling a vessel.
const COLUMNS: f64 = 200.0;
/// Separate pools of water listed.
const POOLS: usize = 5;
/// Moments checked between the two next to the closest one.
const FINER: usize = 16;

/// Smallest distance between two parts.
#[derive(Debug, Clone, Serialize)]
pub struct GapReport {
    /// Names of the parts.
    pub parts: [String; 2],
    /// Smallest distance in meters; 0 if they overlap.
    pub gap: f64,
    /// Deepest point of one part inside the other, if they overlap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlap: Option<f64>,
    /// Closest points on the first and second part, in the world.
    pub at: [[f64; 3]; 2],
    /// When they are closest, in seconds, for an animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    /// The gap at the moment when it is largest, for an animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub largest_gap: Option<f64>,
}

/// Thickness of the walls of a part.
#[derive(Debug, Clone, Serialize)]
pub struct ThicknessReport {
    /// Name of the part.
    pub part: String,
    /// Thinnest wall in meters.
    pub thinnest: f64,
    /// Surface points on both sides of it.
    pub at: [[f64; 3]; 2],
    /// Half of the surface has a wall thinner than this behind it.
    pub median: f64,
}

/// Material met along a line.
#[derive(Debug, Clone, Serialize)]
pub struct LineReport {
    /// Material in order, clipped to the line.
    pub solid: Vec<LineSolid>,
}

/// One piece of material on a line.
#[derive(Debug, Clone, Serialize)]
pub struct LineSolid {
    /// Name of the part.
    pub part: String,
    /// Distances from the start of the line where it is entered and left, in meters.
    pub from_to: [f64; 2],
    /// Length of the piece in meters.
    pub length: f64,
}

/// What parts hold when filled from above until they run over.
#[derive(Debug, Clone, Serialize)]
pub struct CapacityReport {
    /// All pools together, in cubic meters.
    pub volume: f64,
    /// The same in liters.
    pub liters: f64,
    /// The largest separate pools.
    pub pools: Vec<Pool>,
    /// Spacing of the columns it was measured with, in meters.
    pub cell: f64,
}

/// Water that lies together.
#[derive(Debug, Clone, Serialize)]
pub struct Pool {
    /// In cubic meters.
    pub volume: f64,
    /// Height of the deepest point.
    pub bottom: f64,
    /// Height of the water surface.
    pub surface: f64,
    /// Where it runs over; none if it is closed all around.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spills_at: Option<[f64; 3]>,
}

fn fail(message: String) -> ProjectError {
    ProjectError::Animation(message)
}

fn find<'a>(bodies: &'a [Body], skipped: &[String], name: &str) -> ProjectResult<&'a Body> {
    bodies
        .iter()
        .find(|body| body.name == name || body.entity.to_string() == name)
        .ok_or_else(|| {
            if skipped.iter().any(|other| other == name) {
                return fail(format!("`{name}` is not solid"));
            }
            let names: Vec<_> = bodies.iter().map(|body| body.name.as_str()).collect();
            fail(format!("no part `{name}`; there are {}", names.join(", ")))
        })
}

/// Solid parts of the scene with every joint at 0, ready to be measured.
pub struct Measure<'a> {
    project: &'a Project,
    bodies: Vec<Body>,
    skipped: Vec<String>,
}

impl Project {
    /// Prepare to measure the scene. Everything is in world coordinates.
    pub fn measure(&self) -> ProjectResult<Measure<'_>> {
        let (bodies, skipped) = self.bodies(&self.rest_scene()?)?;
        Ok(Measure {
            project: self,
            bodies,
            skipped,
        })
    }
}

impl Measure<'_> {
    fn find(&self, name: &str) -> ProjectResult<&Body> {
        find(&self.bodies, &self.skipped, name)
    }

    /// Smallest distance between two parts, with every joint at 0 or during a clip.
    pub fn gap(&self, parts: [&str; 2], clip: Option<&Clip>) -> ProjectResult<GapReport> {
        let (a, b) = (self.find(parts[0])?, self.find(parts[1])?);
        if a.entity == b.entity {
            return Err(fail(format!("`{}` is the same part twice", parts[0])));
        }
        let points = [&a.points, &b.points];
        let at = |times: &[f64], clip: &Clip, points: [&Cloud; 2]| -> ProjectResult<Vec<Closest>> {
            let scenes = times
                .iter()
                .map(|time| self.project.posed_scene(clip, *time))
                .collect::<ProjectResult<Vec<_>>>()?;
            Ok(parallel_map(&scenes, |scene| {
                let moved = |body: &Body| motions(std::slice::from_ref(body), scene)[0];
                closest([a, b], points, [moved(a), moved(b)])
            }))
        };
        let least = |found: &[Closest]| {
            (0..found.len())
                .min_by(|i, j| found[*i].gap.total_cmp(&found[*j].gap))
                .unwrap_or(0)
        };
        let (found, time, largest) = if let Some(clip) = clip {
            let steps = steps(self.project.scene(), clip).0;
            let step = clip.duration / steps as f64;
            let times: Vec<f64> = (0..=steps).map(|i| step * i as f64).collect();
            // A few points find the way to the closest places, except to the deepest ones.
            let thin = points.map(Cloud::thinned);
            let mut coarse = at(&times, clip, [&thin[0], &thin[1]])?;
            if coarse[least(&coarse)].gap <= a.spacing.min(b.spacing) * 1e-2 {
                coarse = at(&times, clip, points)?;
            }
            let middle = times[least(&coarse)];
            let times: Vec<f64> = (0..=FINER)
                .map(|i| middle + step * (i as f64 / FINER as f64 * 2.0 - 1.0))
                .map(|time| time.clamp(0.0, clip.duration))
                .collect();
            let fine = at(&times, clip, points)?;
            let best = least(&fine);
            let all = coarse
                .iter()
                .chain(&fine)
                .map(|closest| closest.gap.max(0.0));
            (fine[best], Some(times[best]), all.reduce(f64::max))
        } else {
            let still = [DMat4::IDENTITY; 2];
            (closest([a, b], points, still), None, None)
        };
        Ok(GapReport {
            parts: [a.name.clone(), b.name.clone()],
            gap: found.gap.max(0.0),
            overlap: (found.gap < 0.0).then_some(-found.gap),
            at: found.at.map(|p| p.to_array()),
            time,
            largest_gap: largest,
        })
    }

    /// Thinnest wall of a part, optionally only within a ball.
    pub fn thickness(
        &self,
        part: &str,
        within: Option<(DVec3, f64)>,
    ) -> ProjectResult<ThicknessReport> {
        let body = self.find(part)?;
        let inside = |p: DVec3| within.is_none_or(|(center, radius)| p.distance(center) <= radius);
        let samples = body.field.surface_samples(SAMPLES);
        let samples: Vec<_> = samples.into_iter().filter(|s| inside(s.0)).collect();
        let chunks: Vec<_> = samples.chunks(256).collect();
        let mut walls: Vec<(f64, DVec3, DVec3, f64)> = parallel_map(&chunks, |chunk| {
            let walls = chunk.iter().filter_map(|(p, normal, area)| {
                let thickness = wall_behind(&body.field, *p, *normal)?;
                Some((thickness, *p, *p - *normal * thickness, *area))
            });
            walls.collect::<Vec<_>>()
        })
        .concat();
        walls.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(first) = walls.first() else {
            return Err(fail(format!("found no wall of `{part}` there")));
        };
        let half = walls.iter().map(|wall| wall.3).sum::<f64>() * 0.5;
        let mut sum = 0.0;
        let median = walls.iter().find(|wall| {
            sum += wall.3;
            sum >= half
        });
        Ok(ThicknessReport {
            part: body.name.clone(),
            thinnest: first.0,
            at: [first.1.to_array(), first.2.to_array()],
            median: median.unwrap_or(first).0,
        })
    }

    /// Every piece of material on a straight line.
    pub fn line(&self, from: DVec3, to: DVec3) -> ProjectResult<LineReport> {
        let length = from.distance(to);
        if !(length > 0.0 && length.is_finite()) {
            return Err(fail("a line needs two different points".into()));
        }
        let mut solid: Vec<LineSolid> = Vec::new();
        for body in &self.bodies {
            for [enter, leave] in body.field.solid_along(from, (to - from) / length) {
                let (enter, leave) = (enter.max(0.0), leave.min(length));
                if leave > enter {
                    solid.push(LineSolid {
                        part: body.name.clone(),
                        from_to: [enter, leave],
                        length: leave - enter,
                    });
                }
            }
        }
        solid.sort_by(|a, b| a.from_to[0].total_cmp(&b.from_to[0]));
        Ok(LineReport { solid })
    }

    /// How much parts hold together, up to where it runs over or up to a height.
    pub fn capacity(&self, parts: &[&str], level: Option<f64>) -> ProjectResult<CapacityReport> {
        let fields: Vec<&MeshField> = parts
            .iter()
            .map(|name| Ok(&self.find(name)?.field))
            .collect::<ProjectResult<_>>()?;
        if fields.is_empty() {
            return Err(fail("`parts` must name what holds the water".into()));
        }
        Ok(fill(&fields, level.unwrap_or(f64::INFINITY)))
    }
}

/// Points from which walls are measured.
const SAMPLES: usize = 20_000;
/// Sides of a wall face away from each other, by at least this cosine. Without it,
/// every corner would count as a wall of no thickness.
const OPPOSITE: f64 = 0.94;

fn wall_behind(field: &MeshField, p: DVec3, normal: DVec3) -> Option<f64> {
    // The first crossing is `p` itself.
    let crossings = field.crossings_along(p, -normal);
    let start = crossings
        .iter()
        .map(|c| c.0.abs())
        .fold(f64::INFINITY, f64::min);
    let next = crossings.iter().find(|c| c.0 > start.max(1e-9) * 1.001)?;
    let thickness = next.0;
    // Halfway through a wall, its two sides are the closest surface, and it goes on
    // from there. Neither is so where faces only happen to meet along an edge.
    let middle = p - normal * (thickness * 0.5);
    let (u, v) = normal.any_orthonormal_pair();
    let goes_on = |i: u32| {
        let (sin, cos) = (std::f64::consts::PI * f64::from(i) / 8.0).sin_cos();
        let step = (u * cos + v * sin) * thickness;
        field.contains(middle + step) && field.contains(middle - step)
    };
    let wall =
        next.1 >= OPPOSITE && field.unsigned(middle) >= thickness * 0.4 && (0..8).any(goes_on);
    wall.then_some(thickness)
}

#[derive(Clone, Copy)]
struct Closest {
    /// Negative by the depth of an overlap.
    gap: f64,
    at: [DVec3; 2],
}

/// Looks for the deepest point inside a body, or else for the points closest to it.
struct Near {
    deepest: f64,
    spot: DVec3,
    /// Points this much farther than the closest one may lead to a closer place.
    spacing: f64,
    best: f64,
    /// Distances and places of close points in the world.
    found: Vec<(f64, DVec3)>,
    /// Motion of the body that points are measured against.
    world: DMat4,
}

impl Near {
    fn limit(&self) -> f64 {
        (self.best * 1.5).max(self.best + self.spacing)
    }
}

impl Search for Near {
    fn wants(&self, least: f64, most: f64) -> bool {
        // How close others are no longer matters once there is an overlap.
        most > self.deepest || self.deepest == 0.0 && -most <= self.limit() && least <= 0.0
    }

    fn visit(&mut self, _: DVec3, spot: DVec3, depth: f64) {
        if depth > self.deepest {
            (self.deepest, self.spot) = (depth, self.world.transform_point3(spot));
        }
        self.best = self.best.min(depth.abs());
        if self.deepest == 0.0 && depth.abs() <= self.limit() {
            self.found
                .push((depth.abs(), self.world.transform_point3(spot)));
        }
    }
}

/// Closest points of two bodies that have moved from their rest poses.
fn closest([a, b]: [&Body; 2], points: [&Cloud; 2], [move_a, move_b]: [DMat4; 2]) -> Closest {
    // Fewer points lie farther apart.
    let sparse = points[0].len() < a.points.len();
    let mut search = Near {
        deepest: 0.0,
        spot: DVec3::ZERO,
        spacing: a.spacing.max(b.spacing) * if sparse { 2.0 } else { 1.0 },
        best: f64::INFINITY,
        found: Vec::new(),
        world: move_b,
    };
    points[0].search(&b.field, move_b.inverse() * move_a, &mut search);
    search.world = move_a;
    points[1].search(&a.field, move_a.inverse() * move_b, &mut search);
    if search.deepest > 0.0 {
        return Closest {
            gap: -search.deepest,
            at: [search.spot; 2],
        };
    }
    let limit = search.limit();
    let mut near = search.found;
    near.retain(|(distance, _)| *distance <= limit);
    near.sort_by(|x, y| x.0.total_cmp(&y.0));
    let (back_a, back_b) = (move_a.inverse(), move_b.inverse());
    // Neighboring places have neighboring closest triangles.
    let (mut hint_a, mut hint_b) = (0, 0);
    let mut onto_a = |p: DVec3| {
        let (closest, hint) = a.field.closest_point(back_a.transform_point3(p), hint_a);
        hint_a = hint;
        move_a.transform_point3(closest)
    };
    let mut onto_b = |p: DVec3| {
        let (closest, hint) = b.field.closest_point(back_b.transform_point3(p), hint_b);
        hint_b = hint;
        move_b.transform_point3(closest)
    };
    let mut best = Closest {
        gap: f64::INFINITY,
        at: [DVec3::ZERO; 2],
    };
    let mut starts: Vec<DVec3> = Vec::new();
    for (distance, p) in near {
        if starts.len() == 12 {
            break;
        }
        if starts.iter().any(|q| q.distance(p) < distance) {
            continue;
        }
        starts.push(p);
        // Going back and forth between the closest points only ever gets closer.
        let mut on_a = onto_a(p);
        let mut on_b = onto_b(on_a);
        let mut gap = on_a.distance(on_b);
        for _ in 0..100 {
            on_a = onto_a(on_b);
            on_b = onto_b(on_a);
            let closer = on_a.distance(on_b);
            let done = closer > gap * (1.0 - 1e-5);
            gap = closer;
            if done {
                break;
            }
        }
        if gap < best.gap {
            best = Closest {
                gap,
                at: [on_a, on_b],
            };
        }
    }
    best
}

/// Free space in one column, between two heights.
struct Space {
    column: usize,
    low: f64,
    high: f64,
}

/// Fill the space in and around solids that water from above cannot leave.
///
/// The space is cut into vertical columns. Water stands as high as the lowest way out,
/// which a search from the outside finds: a way is as high as its highest point.
fn fill(fields: &[&MeshField], level: f64) -> CapacityReport {
    let (min, max) = fields
        .iter()
        .map(|field| field.bounds())
        .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |a, b| {
            (a.0.min(b.0), a.1.max(b.1))
        });
    let size = max - min;
    let cell = size.x.max(size.z) / COLUMNS;
    // One empty column on every side.
    let wide = (size.x / cell).ceil() as usize + 2;
    let deep = (size.z / cell).ceil() as usize + 2;
    let origin = (min + max) * 0.5 - DVec3::new(wide as f64, 0.0, deep as f64) * 0.5 * cell;
    let center = |column: usize| {
        let (i, k) = (column % wide, column / wide);
        origin + DVec3::new(i as f64 + 0.5, 0.0, k as f64 + 0.5) * cell
    };
    let free = |x: f64, z: f64| -> Vec<[f64; 2]> {
        let start = DVec3::new(x, 0.0, z);
        let mut solid: Vec<[f64; 2]> = fields
            .iter()
            .flat_map(|field| field.solid_along(start, DVec3::Y))
            .collect();
        solid.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut low = f64::NEG_INFINITY;
        let mut free = Vec::new();
        for [from, to] in solid {
            if from > low {
                free.push([low, from]);
            }
            low = low.max(to);
        }
        free.push([low, f64::INFINITY]);
        free
    };
    let rows: Vec<usize> = (0..deep).collect();
    let columns: Vec<Vec<[f64; 2]>> = parallel_map(&rows, |k| {
        let row = (0..wide).map(|i| center(k * wide + i));
        row.map(|p| free(p.x, p.z)).collect::<Vec<_>>()
    })
    .concat();
    let mut spaces: Vec<Space> = Vec::new();
    let mut first = vec![0];
    for (column, free) in columns.iter().enumerate() {
        spaces.extend(free.iter().map(|[low, high]| Space {
            column,
            low: *low,
            high: *high,
        }));
        first.push(spaces.len());
    }
    // Ways from one space to the next, with the height of their floor and the place.
    let ways: Vec<(usize, usize, f64, DVec3)> = parallel_map(&rows, |k| {
        let mut ways = Vec::new();
        for i in 0..wide {
            let here = k * wide + i;
            let beside = [(i + 1 < wide, here + 1), (k + 1 < deep, here + wide)];
            for (_, there) in beside.into_iter().filter(|(exists, _)| *exists) {
                for a in first[here]..first[here + 1] {
                    for b in first[there]..first[there + 1] {
                        let (from, to) = (center(here), center(there));
                        if let Some((height, at)) =
                            way(fields, &free, [&spaces[a], &spaces[b]], from, to)
                        {
                            ways.push((a, b, height, at.with_y(height)));
                        }
                    }
                }
            }
        }
        ways
    })
    .concat();
    let mut beside: Vec<Vec<(usize, f64, DVec3)>> = vec![Vec::new(); spaces.len()];
    for (a, b, height, at) in &ways {
        beside[*a].push((*b, *height, *at));
        beside[*b].push((*a, *height, *at));
    }

    let mut levels = vec![f64::INFINITY; spaces.len()];
    let mut spills: Vec<Option<DVec3>> = vec![None; spaces.len()];
    let mut queue = BinaryHeap::new();
    for (index, space) in spaces.iter().enumerate() {
        let (i, k) = (space.column % wide, space.column / wide);
        if i == 0 || k == 0 || i + 1 == wide || k + 1 == deep {
            levels[index] = f64::NEG_INFINITY;
            queue.push(Reverse((Height(f64::NEG_INFINITY), index)));
        }
    }
    while let Some(Reverse((Height(height), index))) = queue.pop() {
        if height > levels[index] {
            continue;
        }
        for (next, floor, at) in &beside[index] {
            let reached = height.max(*floor);
            if reached < levels[*next] {
                levels[*next] = reached;
                spills[*next] = if *floor > height {
                    Some(*at)
                } else {
                    spills[index]
                };
                queue.push(Reverse((Height(reached), *next)));
            }
        }
    }

    let top = |index: usize| levels[index].min(level).min(spaces[index].high);
    let wet = |index: usize| top(index) > spaces[index].low;
    let mut seen = vec![false; spaces.len()];
    let mut pools = Vec::new();
    for start in 0..spaces.len() {
        if seen[start] || !wet(start) {
            continue;
        }
        seen[start] = true;
        let mut pool = Pool {
            volume: 0.0,
            bottom: f64::INFINITY,
            surface: f64::NEG_INFINITY,
            spills_at: None,
        };
        let mut highest = f64::NEG_INFINITY;
        let mut open = vec![start];
        while let Some(index) = open.pop() {
            pool.volume += (top(index) - spaces[index].low) * cell * cell;
            pool.bottom = pool.bottom.min(spaces[index].low);
            pool.surface = pool.surface.max(top(index));
            if levels[index] > highest {
                highest = levels[index];
                pool.spills_at = spills[index].map(|p| p.to_array());
            }
            for (next, floor, _) in &beside[index] {
                if !seen[*next] && wet(*next) && *floor < top(index).min(top(*next)) {
                    seen[*next] = true;
                    open.push(*next);
                }
            }
        }
        pools.push(pool);
    }
    pools.sort_by(|a, b| b.volume.total_cmp(&a.volume));
    let volume: f64 = pools.iter().map(|pool| pool.volume).sum();
    pools.retain(|pool| pool.volume > volume * 1e-3);
    pools.truncate(POOLS);
    CapacityReport {
        volume,
        liters: volume * 1000.0,
        pools,
        cell,
    }
}

/// The lowest way between spaces in neighboring columns: the height of its floor.
fn way(
    fields: &[&MeshField],
    free: &impl Fn(f64, f64) -> Vec<[f64; 2]>,
    [a, b]: [&Space; 2],
    from: DVec3,
    to: DVec3,
) -> Option<(f64, DVec3)> {
    let (floor, ceiling) = (a.low.max(b.low), a.high.min(b.high));
    let middle = (from + to) * 0.5;
    if floor >= ceiling {
        return None;
    }
    if floor == f64::NEG_INFINITY {
        return Some((floor, middle));
    }
    // A wall thinner than a column may stand between the two.
    let width = from.distance(to);
    let height = floor + (ceiling - floor).min(width) * 0.1;
    let walls = fields.iter().flat_map(|field| {
        let walls = field.solid_along(from.with_y(height), (to - from) / width);
        walls.into_iter()
    });
    let walls: Vec<_> = walls.filter(|w| w[1] > 0.0 && w[0] < width).collect();
    if walls.is_empty() {
        return Some((floor, middle));
    }
    let mut lowest = floor;
    let mut spot = middle;
    for [enter, leave] in walls {
        let p = from + (to - from) * ((enter.max(0.0) + leave.min(width)) * 0.5 / width);
        let above = free(p.x, p.z)
            .into_iter()
            .filter(|[low, high]| low.max(floor) < high.min(ceiling))
            .map(|[low, _]| low.max(floor))
            .fold(f64::INFINITY, f64::min);
        if above > lowest {
            (lowest, spot) = (above, p);
        }
    }
    lowest.is_finite().then_some((lowest, spot))
}

/// Heights are never NaN.
#[derive(PartialEq, Clone, Copy)]
struct Height(f64);
impl Eq for Height {}
impl PartialOrd for Height {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Height {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_core::UlidGenerator;
    use c3d_solid::Recipe;
    use serde_json::{json, Value};
    use std::f64::consts::PI;

    fn build(parts: Value, animations: Value) -> (tempfile::TempDir, Project) {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = Recipe::from_value(json!({
            "name": "m", "resolution": 128, "parts": parts, "animations": animations
        }))
        .expect("recipe");
        project
            .build_model(&mut UlidGenerator::new(), &recipe)
            .expect("build");
        (temp, project)
    }

    fn near(value: f64, expected: f64, tolerance: f64) {
        assert!((value - expected).abs() <= tolerance, "{value} {expected}");
    }

    #[test]
    fn gap_between_edges_and_while_moving() {
        // Two boxes whose edges cross in midair, where no corner is close.
        let parts = json!([
            { "name": "a", "resolution": 160, "shape": { "op": "box", "size": [2, 0.2, 0.2], "rotate": [45, 0, 0] } },
            { "name": "b", "resolution": 160, "joint": { "type": "prismatic", "axis": "y" },
              "shape": { "op": "box", "size": [0.2, 0.2, 2], "rotate": [0, 0, 45], "at": [0.13, 1, 0.21] } }
        ]);
        let animations = json!([{ "name": "go", "duration": 1, "tracks": [
            { "part": "b", "keys": [[0, 0], [0.4, -0.7], [1, 0]] }] }]);
        let (_temp, project) = build(parts, animations);
        let measure = project.measure().expect("measure");
        let diagonal = 0.2 * 2f64.sqrt();
        let rest = measure.gap(["a", "b"], None).expect("gap");
        near(rest.gap, 1.0 - diagonal, 1e-4);
        near(rest.at[0][0], 0.13, 1e-2);
        let clip = project.animations().expect("clips").pop();
        let moving = measure.gap(["b", "a"], clip.as_ref()).expect("gap");
        near(moving.gap, 0.3 - diagonal, 1e-4);
        near(moving.time.expect("time"), 0.4, 0.01);
        near(moving.largest_gap.expect("largest"), 1.0 - diagonal, 1e-4);
        assert!(moving.overlap.is_none());
        let message = measure.gap(["a", "c"], None).expect_err("name").to_string();
        assert!(message.contains("no part `c`"), "{message}");
    }

    #[test]
    fn overlap_and_lines() {
        let parts = json!([
            { "name": "a", "shape": { "op": "box", "size": [1, 1, 1] } },
            { "name": "b", "shape": { "op": "box", "size": [1, 0.5, 0.5], "at": [0.9, 0, 0] } }
        ]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let gap = measure.gap(["a", "b"], None).expect("gap");
        assert_eq!(gap.gap, 0.0);
        near(gap.overlap.expect("overlap"), 0.1, 1e-4);
        let line = measure
            .line(DVec3::new(0.0, 0.1, 0.1), DVec3::new(3.0, 0.1, 0.1))
            .expect("line");
        let found: Vec<_> = line
            .solid
            .iter()
            .map(|s| (s.part.as_str(), s.from_to))
            .collect();
        assert_eq!(found.len(), 2, "{found:?}");
        near(found[0].1[1], 0.5, 1e-4);
        near(found[1].1[0], 0.4, 1e-4);
        near(line.solid[1].length, 1.0, 1e-4);
    }

    #[test]
    fn thinnest_wall() {
        // A box with walls 0.1 thick, but 0.04 at the bottom, and chamfers that are no walls.
        let parts = json!([{ "name": "tray", "resolution": 160, "shape": { "op": "difference", "children": [
            { "op": "box", "size": [1, 0.5, 1], "round": 0.02 },
            { "op": "box", "size": [0.8, 0.5, 0.8], "at": [0, 0.04, 0] } ] } }]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let wall = measure.thickness("tray", None).expect("wall");
        near(wall.thinnest, 0.04, 1e-3);
        near(wall.at[0][1].min(wall.at[1][1]), -0.25, 2e-3);
        let side = measure
            .thickness("tray", Some((DVec3::new(0.5, 0.1, 0.0), 0.12)))
            .expect("wall");
        near(side.thinnest, 0.1, 1e-3);
    }

    #[test]
    fn a_vessel_runs_over_at_its_lowest_way_out() {
        // A jar, 1 high inside, with a hole of radius 0.05 in its side at height 0.6.
        let jar = |hole: bool| {
            let mut children = vec![
                json!({ "op": "cylinder", "radius": 0.5, "height": 1.1, "at": [0, 0.45, 0] }),
                json!({ "op": "cylinder", "radius": 0.4, "height": 1.2, "at": [0, 0.6, 0] }),
            ];
            if hole {
                children.push(json!({ "op": "cylinder", "radius": 0.05, "height": 0.4,
                    "rotate": [0, 0, 90], "at": [0.5, 0.65, 0] }));
            }
            json!({ "name": "jar", "shape": { "op": "difference", "children": children } })
        };
        let lid = json!({ "name": "lid", "shape": { "op": "cylinder", "radius": 0.5, "height": 0.1, "at": [0, 1.04, 0] } });
        let area = PI * 0.16;
        let (_temp, project) = build(json!([jar(false), lid.clone()]), json!([]));
        let measure = project.measure().expect("measure");
        let full = measure.capacity(&["jar"], None).expect("capacity");
        near(full.volume, area, area * 0.01);
        near(full.pools[0].surface, 1.0, 1e-3);
        assert_eq!(full.pools.len(), 1);
        let half = measure.capacity(&["jar"], Some(0.5)).expect("capacity");
        near(half.volume, area * 0.5, area * 0.01);
        let closed = measure.capacity(&["jar", "lid"], None).expect("capacity");
        assert!(closed.pools[0].spills_at.is_none());
        let (_temp, project) = build(json!([jar(true), lid]), json!([]));
        let measure = project.measure().expect("measure");
        for parts in [&["jar"][..], &["jar", "lid"]] {
            let holed = measure.capacity(parts, None).expect("capacity");
            near(holed.volume, area * 0.6, area * 0.02);
            let spot = holed.pools[0].spills_at.expect("spills");
            near(spot[1], 0.6, 0.01);
            assert!(spot[0] > 0.38, "{spot:?}");
        }
    }

    #[test]
    fn thin_walls_do_not_leak() {
        // Walls are 0.004 thick, columns 0.0102 wide.
        let parts = json!([{ "name": "cup", "resolution": 320, "shape": { "op": "difference", "children": [
            { "op": "box", "size": [0.4, 0.4, 0.4] },
            { "op": "box", "size": [0.392, 0.4, 0.392], "at": [0, 0.01, 0] } ] } },
            { "name": "far", "shape": { "op": "box", "size": [0.1, 0.1, 0.1], "at": [2, 0, 0] } }]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let cup = measure.capacity(&["cup", "far"], None).expect("capacity");
        assert!(cup.cell > 0.01);
        near(
            cup.volume,
            0.392 * 0.392 * 0.39,
            0.392 * 0.392 * 0.39 * 0.04,
        );
    }
}
