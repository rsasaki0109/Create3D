//! Wires and other sections that wind around an axis.

use std::f64::consts::TAU;

use c3d_core::math::{DVec2, Length};
use serde::Deserialize;

use crate::outline::{trace, OutlinePoint};
use crate::polygon::Polygon;
use crate::Vec3;

const MOST_TURNS: f64 = 200.0;

/// A coil as written in a recipe.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawCoil {
    radius: Radii,
    height: f64,
    turns: f64,
    wire_radius: Option<f64>,
    points: Option<Vec<OutlinePoint>>,
    #[serde(default)]
    left: bool,
    #[serde(default)]
    round_ends: bool,
    #[serde(default)]
    taper: f64,
}

/// One radius for all turns, or that of the bottom and the top.
#[derive(Deserialize)]
#[serde(untagged)]
enum Radii {
    Same(f64),
    Ends([f64; 2]),
}

/// What is swept along a helix around Y, which starts at the bottom toward +X.
#[derive(Debug, Clone)]
pub(crate) struct Coil {
    /// Distance from the axis at the start, and how much it grows per radian.
    radius: f64,
    growth: f64,
    /// Height at the start, and how much it grows per radian.
    start: f64,
    rise: f64,
    /// Radians from start to end.
    angle: f64,
    section: Section,
    /// -1 on mirrored axes.
    flip: Vec3,
}

#[derive(Debug, Clone)]
enum Section {
    /// Round, square to the helix.
    Wire { radius: f64, round_ends: bool },
    /// Kept upright, with x away from the axis and y along it.
    Outline {
        outline: Polygon,
        low: DVec2,
        high: DVec2,
        /// Radians over which it grows from nothing at each end.
        taper: f64,
        /// Least distance from the axis.
        inner: f64,
        /// How fast places of the section move, per radian, besides going around.
        speed: f64,
    },
}

impl Coil {
    pub(crate) fn new(raw: &RawCoil) -> Result<Self, String> {
        let [bottom, top] = match raw.radius {
            Radii::Same(radius) => [radius; 2],
            Radii::Ends(ends) => ends,
        };
        if !(bottom >= 0.0 && top >= 0.0 && bottom + top > 0.0) {
            return Err("`radius` must be greater than 0, at least at one end".into());
        }
        if raw.height < 0.0 {
            return Err(format!(
                "`height` must not be negative, got {}. For the other direction use `left`",
                raw.height
            ));
        }
        if !(raw.turns > 0.0 && raw.turns <= MOST_TURNS) {
            return Err(format!(
                "`turns` must be more than 0 and at most {MOST_TURNS}, got {}",
                raw.turns
            ));
        }
        let angle = raw.turns * TAU;
        let (growth, rise) = ((top - bottom) / angle, raw.height / angle);
        let section =
            match (raw.wire_radius, &raw.points) {
                (Some(radius), None) => {
                    if radius <= 0.0 {
                        return Err(format!(
                            "`wire_radius` must be greater than 0, got {radius}"
                        ));
                    }
                    if raw.taper != 0.0 {
                        return Err("`taper` goes with `points`, not with `wire_radius`".into());
                    }
                    let step = growth.hypot(rise) * TAU;
                    if raw.turns > 1.0 && step < radius * 2.0 {
                        return Err(format!(
                        "the turns are {step:.6} m apart, less than the wire is thick, {:.6} m; \
                         use fewer turns, a thinner wire, or more `height`",
                        radius * 2.0
                    ));
                    }
                    Section::Wire {
                        radius,
                        round_ends: raw.round_ends,
                    }
                }
                (None, Some(points)) => {
                    if raw.round_ends {
                        return Err("`round_ends` goes with `wire_radius`; use `taper`".into());
                    }
                    let taper = raw.taper.to_radians();
                    if !(0.0..=angle * 0.5).contains(&taper) {
                        return Err(format!(
                        "`taper` is the angle at each end over which the section grows, 0 to {} \
                         degrees here, got {}",
                        angle.to_degrees() * 0.5,
                        raw.taper
                    ));
                    }
                    let outline = trace(points, false)?;
                    let corners = outline.points().iter();
                    let (low, high) = corners
                        .fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(a, b), p| {
                            (a.min(*p), b.max(*p))
                        });
                    let inner = bottom.min(top) + low.x;
                    if inner <= 0.0 {
                        return Err(format!(
                        "`points` reach over the axis: x is measured from `radius`, and the least \
                         is {} at a radius of {}",
                        low.x,
                        bottom.min(top)
                    ));
                    }
                    let mut speed = growth.hypot(rise);
                    if taper > 0.0 {
                        speed += low.abs().max(high.abs()).size() / taper;
                    }
                    Section::Outline {
                        outline,
                        low,
                        high,
                        taper,
                        inner,
                        speed,
                    }
                }
                _ => return Err(
                    "give either `wire_radius` for a round wire or `points` for the outline of \
                     another section"
                        .into(),
                ),
            };
        Ok(Self {
            radius: bottom,
            growth,
            start: -raw.height * 0.5,
            rise,
            angle,
            section,
            flip: if raw.left {
                Vec3::new(1.0, 1.0, -1.0)
            } else {
                Vec3::ONE
            },
        })
    }

    /// Radius and height of the helix.
    fn at(&self, t: f64) -> DVec2 {
        DVec2::new(self.radius + self.growth * t, self.start + self.rise * t)
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let p = p * self.flip;
        let flat = DVec2::new(p.x, -p.z);
        let place = DVec2::new(flat.size(), p.y);
        let around = flat.y.atan2(flat.x).rem_euclid(TAU);
        match &self.section {
            Section::Wire { radius, round_ends } => {
                self.wire(p, place, around, *radius, *round_ends)
            }
            Section::Outline {
                outline,
                low,
                high,
                taper,
                inner,
                speed,
            } => {
                let size = |t: f64| {
                    if *taper > 0.0 {
                        (t.min(self.angle - t) / taper).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                };
                let section = |q: DVec2, size: f64| {
                    if size < 1e-6 {
                        q.size()
                    } else {
                        outline.distance(q / size, false) * size
                    }
                };
                // Turns whose sections can be the closest, in the plane through the axis.
                let box_gap = |t: f64| {
                    let (q, size) = (place - self.at(t), size(t));
                    (q - q.clamp(*low * size, *high * size)).size()
                };
                let turns = ((self.angle - around) / TAU).floor();
                let close = (place.y - self.start) / self.rise.max(1e-12) - around;
                let first = (close / TAU).round().clamp(0.0, turns.max(0.0));
                let mut best = f64::INFINITY;
                if turns >= 0.0 {
                    let mut visit = |turn: f64| {
                        let t = around + turn * TAU;
                        if box_gap(t) <= best.max(0.0) {
                            best = best.min(section(place - self.at(t), size(t)));
                        }
                    };
                    visit(first);
                    for turn in 0..=turns as u32 {
                        if f64::from(turn) != first {
                            visit(f64::from(turn));
                        }
                    }
                }
                let steep = |radius: f64| (1.0 + (speed / radius).powi(2)).sqrt().recip();
                let mut distance = if place.x < *inner {
                    // Going around the axis is quicker close to it.
                    let slope = steep((place.x * 0.5).max(1e-12));
                    (inner - place.x).max((best * slope).min(*inner))
                } else {
                    best * steep(*inner)
                };
                // The faces at both ends.
                for t in [0.0, self.angle] {
                    let out = DVec2::from_angle(t);
                    let across = flat.perp_dot(out);
                    let q = DVec2::new(flat.dot(out), p.y) - self.at(t);
                    let face = section(q, size(t)).max(0.0).hypot(across);
                    distance = if distance < 0.0 {
                        distance.max(-face)
                    } else {
                        distance.min(face)
                    };
                }
                distance
            }
        }
    }

    fn wire(&self, p: Vec3, place: DVec2, around: f64, radius: f64, round_ends: bool) -> f64 {
        let gap = |t: f64| {
            let at = self.at(t);
            let beside = 2.0 * place.x * at.x * (1.0 - (t - around).cos());
            (place - at).length_squared() + beside
        };
        // Start from the closest turns at this angle, and from the same height.
        let level = (place.y - self.start) / self.rise.max(1e-12);
        let mut starts = [(f64::INFINITY, 0.0); 4];
        let last = (self.angle / TAU).ceil() as u32;
        for turn in 0..=last + 1 {
            let t = around + (f64::from(turn) - 1.0) * TAU;
            let t = t.clamp(0.0, self.angle);
            let gap = gap(t);
            if gap < starts[2].0 {
                starts[2] = (gap, t);
                starts[..3].sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
        let level = level.clamp(0.0, self.angle);
        starts[3] = (gap(level), level);
        let mut best = f64::INFINITY;
        for (_, mut t) in starts.into_iter().filter(|(gap, _)| gap.is_finite()) {
            for _ in 0..8 {
                let at = self.at(t);
                let (sin, cos) = (t - around).sin_cos();
                let down = place.x * at.x * sin + self.growth * (at.x - place.x * cos)
                    - self.rise * (place.y - at.y);
                let bend = place.x * (at.x * cos + 2.0 * self.growth * sin)
                    + self.growth * self.growth
                    + self.rise * self.rise;
                let plain = at.x * at.x + self.growth * self.growth + self.rise * self.rise;
                let step = down / if bend > plain * 0.1 { bend } else { plain };
                let next = (t - step.clamp(-0.7, 0.7)).clamp(0.0, self.angle);
                let moved = (next - t).abs();
                t = next;
                if moved < 1e-9 {
                    break;
                }
            }
            // Flat ends are looked at below.
            if round_ends || (t > 0.0 && t < self.angle) {
                best = best.min(gap(t));
            }
        }
        let full = best.sqrt() - radius;
        if round_ends {
            return full;
        }
        let ends = [(0.0, 1.0), (self.angle, -1.0)].map(|(t, way)| {
            let (sin, cos) = t.sin_cos();
            let at = self.at(t);
            let out = Vec3::new(cos, 0.0, -sin);
            let ahead = Vec3::new(-sin, 0.0, -cos) * at.x + out * self.growth + Vec3::Y * self.rise;
            let offset = p - out * at.x - Vec3::Y * at.y;
            let height = offset.dot(ahead.unit()) * way;
            let beside = (offset.length_squared() - height * height).max(0.0).sqrt();
            (beside - radius).max(0.0).hypot(height)
        });
        let end = ends[0].min(ends[1]);
        if full < 0.0 {
            full.max(-end)
        } else {
            full.min(end)
        }
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let (low, high) = match &self.section {
            Section::Wire { radius, .. } => (DVec2::splat(-radius), DVec2::splat(*radius)),
            Section::Outline { low, high, .. } => (low.min(DVec2::ZERO), high.max(DVec2::ZERO)),
        };
        let wide = self.radius.max(self.at(self.angle).x) + high.x;
        let (a, b) = (
            Vec3::new(-wide, self.start + low.y, -wide) * self.flip,
            Vec3::new(wide, high.y - self.start, wide) * self.flip,
        );
        (a.min(b), a.max(b))
    }

    pub(crate) fn smallest_feature(&self) -> f64 {
        match &self.section {
            Section::Wire { radius, .. } => radius * 2.0,
            Section::Outline { low, high, .. } => (*high - *low).min_element(),
        }
    }

    pub(crate) fn flipped(&self, flip: Vec3) -> Self {
        Self {
            flip: self.flip * flip,
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coils() -> Vec<Coil> {
        let ridge = serde_json::json!([[-0.05, -0.12], [0.15, -0.05], [0.15, 0.05], [-0.05, 0.12]]);
        [
            serde_json::json!({"radius": 1.0, "height": 1.5, "turns": 3.3, "wire_radius": 0.1}),
            serde_json::json!({"radius": [1.0, 0.3], "height": 1.0, "turns": 2.5,
                "wire_radius": 0.1, "left": true, "round_ends": true}),
            serde_json::json!({"radius": [0.2, 1.2], "height": 0.0, "turns": 3.0,
                "wire_radius": 0.05}),
            serde_json::json!({"radius": 0.3, "height": 2.0, "turns": 0.6, "wire_radius": 0.1}),
            serde_json::json!({"radius": 1.0, "height": 1.5, "turns": 3.3, "points": ridge}),
            serde_json::json!({"radius": 1.0, "height": 1.0, "turns": 1.4, "points": ridge,
                "taper": 60}),
        ]
        .into_iter()
        .map(|raw| Coil::new(&serde_json::from_value(raw).unwrap()).unwrap())
        .collect()
    }

    fn points() -> impl Iterator<Item = Vec3> {
        (0..6000).map(|i| {
            let f = |m: i32| f64::from(i % m) / f64::from(m) * 2.0 - 1.0;
            Vec3::new(f(47) * 1.5, f(43) * 1.2, f(13) * 1.5)
        })
    }

    #[test]
    fn values_are_lower_bounds() {
        for (k, coil) in coils().iter().enumerate() {
            let found: Vec<(Vec3, f64)> = points().map(|p| (p, coil.distance(p))).collect();
            let inside = found.iter().filter(|(_, d)| *d < 0.0);
            let inside: Vec<_> = inside.collect();
            assert!(inside.len() > 20, "{k}: {}", inside.len());
            for (p, out) in found.iter().filter(|(_, d)| *d > 0.0) {
                for (q, within) in &inside {
                    // The surface is somewhere between them.
                    assert!(out - within <= p.distance(*q) * 1.0001, "{k} {p} {q}");
                }
            }
        }
    }

    #[test]
    fn wires_are_as_far_as_their_helix() {
        for coil in &coils()[..4] {
            let Section::Wire { radius, .. } = coil.section else {
                unreachable!()
            };
            for p in points().step_by(5) {
                let q = p * coil.flip;
                let closest = (0..=3000)
                    .map(|i| {
                        let t = coil.angle * f64::from(i) / 3000.0;
                        let at = coil.at(t);
                        q.distance(Vec3::new(at.x * t.cos(), at.y, -at.x * t.sin()))
                    })
                    .fold(f64::INFINITY, f64::min);
                let distance = coil.distance(p);
                // Flat ends are farther away than round ones.
                assert!(distance > closest - radius - 1e-3, "{p}: {distance}");
                assert!(
                    distance < closest - radius + radius + 1e-3,
                    "{p}: {distance}"
                );
            }
        }
    }
}
