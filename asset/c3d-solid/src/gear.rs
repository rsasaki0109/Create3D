//! Involute gears and racks, and how they fit together.
//!
//! Teeth are what a rack-shaped cutter leaves, so that any two gears of the same module run
//! together, small ones included.

use std::f64::consts::{PI, TAU};

use c3d_core::math::{DVec2, Length};

use crate::polygon::Polygon;
use crate::Vec3;

pub(crate) const MAX_TEETH: u32 = 400;
/// Height of teeth beyond the pitch circle, and depth below it, in modules.
const TIP: f64 = 1.0;
const ROOT: f64 = 1.25;
/// Room between teeth in modules, if not given.
const BACKLASH: f64 = 0.05;

/// Teeth cut into the edge of a disc, the hole of a ring, or the side of a bar.
///
/// The outline is seen from +Y, with X to the right and -Z up. The axis is Y.
#[derive(Debug, Clone)]
pub(crate) struct Gear {
    form: Form,
    teeth: u32,
    module: f64,
    pressure_angle: f64,
    half: f64,
    /// Slope of the teeth against the axis, times the way around per height at the pitch
    /// circle.
    helix: f64,
    /// Where the middle of a tooth is: angle from X, or place along X for a rack.
    turn: f64,
    outline: Outline,
}

#[derive(Debug, Clone)]
enum Outline {
    /// Teeth all around, the first one at an angle.
    Round {
        half: Box<HalfTooth>,
        first: f64,
    },
    Straight(Polygon),
}

/// All that is needed of a round outline. It is the same in every tooth and on both of its
/// sides, so the closest place is always on the half tooth that a point is next to.
#[derive(Debug, Clone)]
struct HalfTooth {
    teeth: u32,
    /// From the middle of a tooth at its tip to the middle of the gap.
    line: Vec<DVec2>,
    /// Region that is solid next to the line. It goes on past the middles.
    solid: Polygon,
}

impl HalfTooth {
    /// Takes radius and angle from the middle of a tooth, from root to tip.
    fn new(teeth: u32, side: &[(f64, f64)]) -> Self {
        let step = TAU / f64::from(teeth);
        let place = |(r, angle): (f64, f64)| DVec2::from_angle(angle) * r;
        let points: Vec<DVec2> = side.iter().rev().copied().map(place).collect();
        let (tip, root) = (side[side.len() - 1], side[0]);
        let before = place((tip.0, -tip.1));
        let after = place((root.0, step - root.1));
        let mut line = vec![(before + points[0]) / 2.0];
        line.extend(&points);
        line.push((points[points.len() - 1] + after) / 2.0);
        let behind = DVec2::from_angle(step / 4.0) * -tip.0;
        let mut solid = vec![behind, before];
        solid.extend(points);
        solid.push(after);
        Self {
            teeth,
            line,
            solid: Polygon::new(solid),
        }
    }

    fn distance(&self, p: DVec2) -> f64 {
        let step = TAU / f64::from(self.teeth);
        let angle = p.y.atan2(p.x);
        let beside = (angle - (angle / step).round() * step).abs();
        let p = DVec2::from_angle(beside) * p.size();
        let edges = self.line.windows(2).map(|edge| {
            let along = edge[1] - edge[0];
            let t = ((p - edge[0]).dot(along) / along.length_squared()).clamp(0.0, 1.0);
            (p - edge[0] - along * t).length_squared()
        });
        let distance = edges.fold(f64::INFINITY, f64::min).sqrt();
        if self.solid.contains(p) {
            -distance
        } else {
            distance
        }
    }
}

impl Outline {
    fn distance(&self, p: DVec2, turn: f64) -> f64 {
        match self {
            Outline::Round { half, first } => {
                half.distance(DVec2::from_angle(-turn - first).rotate(p))
            }
            Outline::Straight(polygon) => polygon.distance(p - DVec2::new(turn, 0.0), false),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Form {
    Wheel,
    /// Outer radius.
    Ring(f64),
    /// Distance from the pitch line to the back.
    Rack(f64),
}

/// What an author gives.
pub(crate) struct Teeth {
    pub teeth: u32,
    pub module: f64,
    pub height: f64,
    pub pressure_angle: Option<f64>,
    pub backlash: Option<f64>,
}

impl Teeth {
    fn check(&self, fewest: u32) -> Result<(), String> {
        if !(fewest..=MAX_TEETH).contains(&self.teeth) {
            return Err(format!(
                "`teeth` must be {fewest} to {MAX_TEETH}, got {}",
                self.teeth
            ));
        }
        for (key, value) in [("module", self.module), ("height", self.height)] {
            if value <= 0.0 {
                return Err(format!("`{key}` must be greater than 0, got {value}"));
            }
        }
        if !(14.0..=28.0).contains(&self.angle().to_degrees()) {
            return Err("`pressure_angle` must be 14 to 28 degrees; 20 is usual".into());
        }
        if !(0.0..=0.5 * self.module).contains(&self.backlash()) {
            return Err(format!(
                "`backlash` is the gap between teeth in meters, 0 to half the module; got {}",
                self.backlash()
            ));
        }
        Ok(())
    }

    fn angle(&self) -> f64 {
        self.pressure_angle.unwrap_or(20.0).to_radians()
    }

    fn backlash(&self) -> f64 {
        self.backlash.unwrap_or(BACKLASH * self.module)
    }

    /// Thickness of a tooth at the pitch circle.
    fn thickness(&self) -> f64 {
        (PI * self.module - self.backlash()) / 2.0
    }
}

impl Gear {
    pub(crate) fn wheel(teeth: &Teeth, helix: f64) -> Result<Self, String> {
        teeth.check(5)?;
        Self::new(teeth, Form::Wheel, helix, wheel_outline(teeth))
    }

    /// A ring with teeth inside, `radius` large outside.
    pub(crate) fn ring(teeth: &Teeth, helix: f64, radius: f64) -> Result<Self, String> {
        teeth.check(12)?;
        let least = (f64::from(teeth.teeth) / 2.0 + ROOT) * teeth.module;
        if radius <= least {
            return Err(format!(
                "`ring` is the outer radius. The teeth reach out to {least:.5}, so it must be \
                 larger, got {radius}"
            ));
        }
        Self::new(teeth, Form::Ring(radius), helix, hole_outline(teeth))
    }

    /// A bar with teeth on its -Z side and its pitch line on X, `back` thick below them.
    pub(crate) fn rack(teeth: &Teeth, back: f64) -> Result<Self, String> {
        teeth.check(1)?;
        if back <= 0.0 {
            return Err(format!("`back` must be greater than 0, got {back}"));
        }
        let back = back + ROOT * teeth.module;
        Self::new(teeth, Form::Rack(back), 0.0, rack_outline(teeth, back))
    }

    fn new(teeth: &Teeth, form: Form, helix: f64, outline: Outline) -> Result<Self, String> {
        if helix.abs() > 45.0 {
            return Err(format!("`helix` must be -45 to 45 degrees, got {helix}"));
        }
        Ok(Self {
            form,
            teeth: teeth.teeth,
            module: teeth.module,
            pressure_angle: teeth.angle(),
            half: teeth.height / 2.0,
            helix: helix.to_radians().tan(),
            turn: 0.0,
            outline,
        })
    }

    fn pitch_radius(&self) -> f64 {
        f64::from(self.teeth) * self.module / 2.0
    }

    /// Turn, or shift for a rack, at a height.
    fn turn_at(&self, y: f64) -> f64 {
        self.turn + self.helix * y / self.pitch_radius()
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let flat = DVec2::new(p.x, -p.z);
        let turn = self.turn_at(p.y);
        let teeth = self.outline.distance(flat, turn);
        let side = match self.form {
            Form::Wheel | Form::Rack(_) => teeth,
            Form::Ring(radius) => (flat.size() - radius).max(-teeth),
        };
        // Slanted teeth are closer than they look at one height.
        let side = if self.helix == 0.0 {
            side
        } else {
            let around = (self.pitch_radius() + ROOT * self.module) / self.pitch_radius();
            side / (1.0 + (self.helix * around).powi(2)).sqrt()
        };
        let q = DVec2::new(side, p.y.abs() - self.half);
        q.max(DVec2::ZERO).size() + q.max_element().min(0.0)
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let round = |radius: f64| {
            let half = Vec3::new(radius, self.half, radius);
            (-half, half)
        };
        match self.form {
            Form::Wheel => round(self.pitch_radius() + TIP * self.module),
            Form::Ring(radius) => round(radius),
            Form::Rack(back) => {
                let side = self.pitch_radius() * PI;
                (
                    Vec3::new(self.turn - side, -self.half, -TIP * self.module),
                    Vec3::new(self.turn + side, self.half, back),
                )
            }
        }
    }

    pub(crate) fn smallest_feature(&self) -> f64 {
        // Teeth are about 0.7 modules wide at their tips.
        (self.half * 2.0).min(self.module)
    }

    /// Reflected in X, Y or Z. For racks, Z needs half a turn about Y after it.
    pub(crate) fn mirrored(&self, axis: usize) -> Self {
        let turn = match (axis, self.form) {
            (1, _) => self.turn,
            (0, Form::Wheel | Form::Ring(_)) => PI - self.turn,
            _ => -self.turn,
        };
        Self {
            turn,
            helix: -self.helix,
            ..self.clone()
        }
    }

    pub(crate) fn is_rack(&self) -> bool {
        matches!(self.form, Form::Rack(_))
    }

    /// Move the teeth, in radians, or in meters for a rack.
    pub(crate) fn turn_by(&mut self, turn: f64) {
        self.turn += turn;
    }
}

/// Angle between the start of an involute on its base circle and its point at a radius.
fn involute(base: f64, radius: f64) -> f64 {
    let angle = (base / radius).min(1.0).acos();
    angle.tan() - angle
}

fn wheel_outline(teeth: &Teeth) -> Outline {
    let (m, angle) = (teeth.module, teeth.angle());
    let pitch = f64::from(teeth.teeth) * m / 2.0;
    let half_step = PI / f64::from(teeth.teeth);
    let base = pitch * angle.cos();
    let (root, tip) = (pitch - ROOT * m, pitch + TIP * m);
    let half_tooth = teeth.thickness() / (2.0 * pitch);
    // Half the angle between two teeth, as the straight flanks of the cutter leave it.
    let flank = |r: f64| half_step - (half_tooth + involute(base, pitch) - involute(base, r));
    // As the corner of the cutter leaves it.
    let corner = (PI * m - teeth.thickness()) / 2.0 - ROOT * m * angle.tan();
    let fillet = |r: f64| {
        let along = (r * r - root * root).max(0.0).sqrt();
        along.atan2(root) - (along - corner) / pitch
    };
    // Flanks reach down to where the end of the cutter's straight side last touches.
    let undercut = ROOT * m > pitch * angle.sin().powi(2);
    let lowest = if undercut {
        base
    } else {
        DVec2::new(root, ROOT * m / angle.tan()).size()
    };
    let gap = |r: f64| {
        if r < lowest {
            fillet(r)
        } else if undercut {
            fillet(r).max(flank(r))
        } else {
            flank(r)
        }
    };
    let below = (0..10).map(|i| root + (lowest.min(tip) - root) * (f64::from(i) / 10.0).powi(2));
    // The flank turns evenly with the length of the line that unrolls from the base circle.
    let unrolled = |r: f64| (r * r - base * base).max(0.0).sqrt();
    let (start, end) = (unrolled(lowest), unrolled(tip));
    let above = (0..=16).map(|i| base.hypot(start + (end - start) * f64::from(i) / 16.0));
    // Half a tooth, as radius and angle from its middle. Narrow ones end in a point.
    let mut side: Vec<(f64, f64)> = Vec::new();
    for r in below.chain(above) {
        let half = half_step - gap(r);
        if half < 0.02 * half_step {
            break;
        }
        side.push((r, half));
    }
    Outline::Round {
        half: Box::new(HalfTooth::new(teeth.teeth, &side)),
        first: 0.0,
    }
}

/// The hole in a ring: a gear whose teeth are the gaps, half a step on.
fn hole_outline(teeth: &Teeth) -> Outline {
    let m = teeth.module;
    let pitch = f64::from(teeth.teeth) * m / 2.0;
    let half_step = PI / f64::from(teeth.teeth);
    let base = pitch * teeth.angle().cos();
    let (inner, outer) = ((pitch - TIP * m).max(base), pitch + ROOT * m);
    let half_gap = half_step - teeth.thickness() / (2.0 * pitch);
    let side: Vec<(f64, f64)> = (0..=8)
        .map(|i| inner + (outer - inner) * f64::from(i) / 8.0)
        .map(|r| (r, half_gap + involute(base, pitch) - involute(base, r)))
        .collect();
    Outline::Round {
        half: Box::new(HalfTooth::new(teeth.teeth, &side)),
        first: half_step,
    }
}

fn rack_outline(teeth: &Teeth, back: f64) -> Outline {
    let (m, count) = (teeth.module, f64::from(teeth.teeth));
    let slope = teeth.angle().tan();
    let (low, high) = (
        teeth.thickness() / 2.0 + ROOT * m * slope,
        teeth.thickness() / 2.0 - TIP * m * slope,
    );
    let end = count * PI * m / 2.0;
    let mut points = vec![DVec2::new(end, -back), DVec2::new(end, -ROOT * m)];
    for i in (0..teeth.teeth).rev() {
        let middle = (f64::from(i) - (count - 1.0) / 2.0) * PI * m;
        points.extend(
            [(low, -ROOT), (high, TIP), (-high, TIP), (-low, -ROOT)]
                .map(|(x, y)| DVec2::new(middle + x, y * m)),
        );
    }
    points.extend([DVec2::new(-end, -ROOT * m), DVec2::new(-end, -back)]);
    Outline::Straight(Polygon::new(points))
}

/// A gear somewhere in a part, in model coordinates.
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    gear: Gear,
    center: Vec3,
    /// Unit vectors: +Y, X and -Z of the gear.
    axis: Vec3,
    right: Vec3,
    up: Vec3,
    scale: f64,
}

/// How two gears touch.
pub(crate) struct Contact {
    /// For each gear: its pitch radius, or none for a rack.
    pub radii: [Option<f64>; 2],
    pub centers: [Vec3; 2],
    /// Common axis.
    pub axis: Vec3,
    /// Unit vectors from the centers to where the teeth meet.
    pub toward: [Vec3; 2],
    /// Direction in which the teeth move there.
    pub along: Vec3,
    /// How far teeth and gaps are apart, as a share of the distance between teeth, from
    /// -0.5 to 0.5.
    pub off: f64,
    /// What to turn the first gear by to correct that.
    pub turn: f64,
}

impl Placed {
    pub(crate) fn new(gear: &Gear, place: impl Fn(Vec3) -> Vec3, scale: f64) -> Self {
        let center = place(Vec3::ZERO);
        let direction = |v: Vec3| (place(v) - center) / scale;
        Self {
            gear: gear.clone(),
            center,
            axis: direction(Vec3::Y),
            right: direction(Vec3::X),
            up: direction(-Vec3::Z),
            scale,
        }
    }

    fn module(&self) -> f64 {
        self.gear.module * self.scale
    }

    fn radius(&self) -> f64 {
        self.gear.pitch_radius() * self.scale
    }

    fn describe(&self) -> String {
        let kind = match self.gear.form {
            Form::Wheel => "gear",
            Form::Ring(_) => "ring",
            Form::Rack(_) => "rack",
        };
        format!("{kind} with {} teeth", self.gear.teeth)
    }

    /// Check that two gears fit. The error comes with how much of that is right.
    pub(crate) fn meet(&self, other: &Self) -> Result<Contact, (u32, String)> {
        let (a, b) = (self, other);
        let what = format!("{} and {}", a.describe(), b.describe());
        let axis = b.axis;
        if (a.module() - b.module()).abs() > 1e-6 * b.module() {
            return Err((
                0,
                format!(
                    "{what} need the same `module`, not {:.6} and {:.6}",
                    a.module(),
                    b.module()
                ),
            ));
        }
        if (a.gear.pressure_angle - b.gear.pressure_angle).abs() > 1e-6 {
            return Err((0, format!("{what} need the same `pressure_angle`")));
        }
        let module = b.module();
        let sense = a.axis.dot(axis);
        if sense.abs() < 1.0 - 1e-6 {
            return Err((
                1,
                format!(
                    "the axes of {what} are not parallel. For bevel and worm gears, give \
                     `ratio` instead"
                ),
            ));
        }
        let apart = b.center - a.center;
        let height = apart.dot(axis);
        let halves = [a, b].map(|gear| gear.gear.half * gear.scale);
        let flat = apart - axis * height;
        // Which gear is on the other's inside, or its teeth.
        let (toward, wanted, found) = match (a.gear.form, b.gear.form) {
            (Form::Rack(_), Form::Rack(_)) => {
                return Err((0, "two racks cannot run together".into()));
            }
            (Form::Ring(_), Form::Ring(_)) => {
                return Err((0, "two rings cannot run together".into()));
            }
            (Form::Rack(_), Form::Ring(_)) | (Form::Ring(_), Form::Rack(_)) => {
                return Err((0, "a ring and a rack cannot run together".into()));
            }
            (Form::Rack(_), Form::Wheel) => ([a.up, -a.up], b.radius(), flat.dot(a.up)),
            (Form::Wheel, Form::Rack(_)) => ([-b.up, b.up], a.radius(), -flat.dot(b.up)),
            (first, second) => {
                let (inside, wanted) = match (first, second) {
                    (Form::Wheel, Form::Wheel) => ([1.0, -1.0], a.radius() + b.radius()),
                    (Form::Ring(_), _) => ([1.0, 1.0], a.radius() - b.radius()),
                    _ => ([-1.0, -1.0], b.radius() - a.radius()),
                };
                if wanted < module {
                    return Err((
                        0,
                        format!("the ring needs more teeth than what turns in it: {what}"),
                    ));
                }
                let direction = flat.unit_or(Vec3::ZERO);
                (inside.map(|s| direction * s), wanted, flat.size())
            }
        };
        // Inside a ring, teeth hit each other when the centers are too close to the ring's.
        let inner = [a, b].iter().any(|g| matches!(g.gear.form, Form::Ring(_)));
        let slack = (found - wanted) * if inner { -1.0 } else { 1.0 };
        if !(-0.02 * module..=0.3 * module).contains(&slack) {
            let from = if a.gear.is_rack() || b.gear.is_rack() {
                "center and pitch line"
            } else {
                "centers"
            };
            return Err((
                3,
                format!(
                    "{from} of {what} should be {wanted:.6} apart, module * {} / 2, but are \
                     {found:.6}",
                    match (a.gear.is_rack(), b.gear.is_rack(), inner) {
                        (true, ..) => "teeth".to_string(),
                        (_, true, _) => "teeth".to_string(),
                        (.., false) => format!("({} + {})", a.gear.teeth, b.gear.teeth),
                        _ => format!(
                            "({} - {})",
                            a.gear.teeth.max(b.gear.teeth),
                            a.gear.teeth.min(b.gear.teeth)
                        ),
                    }
                ),
            ));
        }
        let (low, high) = (
            (-halves[0]).max(height - halves[1]),
            halves[0].min(height + halves[1]),
        );
        if high <= low {
            return Err((
                4,
                format!("{what} are not at the same height along their axes"),
            ));
        }
        // The same slope inside a ring, opposite ones side by side.
        let slopes = [a.gear.helix, b.gear.helix];
        let fits = if inner {
            slopes[0] - slopes[1]
        } else {
            slopes[0] + slopes[1]
        };
        if fits.abs() > 1e-6 {
            let how = if inner { "the same" } else { "the opposite" };
            return Err((2, format!("{what} need {how} `helix`")));
        }

        let along = axis.cross(toward[1]);
        let middle = a.center + axis * ((low + high) / 2.0);
        let step = PI * module;
        // How far a tooth is from where the gears meet, along the way teeth move there.
        let shift = |gear: &Self, toward: Vec3| {
            let turn = gear
                .gear
                .turn_at((middle - gear.center).dot(gear.axis) / gear.scale);
            if gear.gear.is_rack() {
                // With an even number, a gap is in the middle.
                let half = f64::from(gear.gear.teeth.is_multiple_of(2)) * step / 2.0;
                let tooth = gear.center + gear.right * (turn * gear.scale + half);
                let meeting = if std::ptr::eq(gear, a) {
                    b.center
                } else {
                    a.center
                };
                (tooth - meeting).dot(along)
            } else {
                let place = DVec2::new(toward.dot(gear.right), toward.dot(gear.up));
                let angle = turn - place.y.atan2(place.x);
                // Turning about the gear's own axis moves teeth this way.
                angle * gear.radius() * gear.axis.cross(toward).dot(along)
            }
        };
        let gap = shift(b, toward[1]) + step / 2.0;
        let share = (gap - shift(a, toward[0])) / step;
        let off = share - share.round();
        let turn = if a.gear.is_rack() {
            off * step * a.right.dot(along).signum() / a.scale
        } else {
            off * step / a.radius() * a.axis.cross(toward[0]).dot(along).signum()
        };
        let radius = |gear: &Self| (!gear.gear.is_rack()).then(|| gear.radius());
        Ok(Contact {
            radii: [radius(a), radius(b)],
            centers: [a.center, b.center],
            axis,
            toward,
            along,
            off,
            turn,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn teeth(teeth: u32) -> Teeth {
        Teeth {
            teeth,
            module: 1.0,
            height: 4.0,
            pressure_angle: None,
            backlash: Some(0.0),
        }
    }

    /// The whole outline, tooth by tooth.
    fn points(outline: &Outline) -> Vec<DVec2> {
        let Outline::Round { half, first } = outline else {
            panic!("only for round gears")
        };
        let side = &half.line[1..half.line.len() - 1];
        let step = TAU / f64::from(half.teeth);
        let tooth = |i: u32| {
            let middle = DVec2::from_angle(first + step * f64::from(i));
            let up = side.iter().rev().map(|p| DVec2::new(p.x, -p.y));
            let all = up.chain(side.iter().copied());
            all.map(move |p| middle.rotate(p)).collect::<Vec<_>>()
        };
        (0..half.teeth).flat_map(tooth).collect()
    }

    #[test]
    fn half_a_tooth_is_enough() {
        for (count, ring) in [(5, false), (17, false), (40, false), (12, true), (33, true)] {
            let outline = if ring {
                hole_outline(&teeth(count))
            } else {
                wheel_outline(&teeth(count))
            };
            let whole = Polygon::new(points(&outline));
            let size = f64::from(count) / 2.0 + 3.0;
            for i in 0..3000 {
                let p = DVec2::new(f64::from(i % 61) - 30.0, f64::from(i % 53) - 26.0) / 25.0;
                let (found, expected) = (
                    outline.distance(p * size, 0.0),
                    whole.distance(p * size, false),
                );
                assert!(
                    (found - expected).abs() < 1e-9,
                    "{count} teeth at {p}: {found}, not {expected}"
                );
            }
        }
    }

    /// Deepest overlap of two outlines, the first turned about its center.
    fn overlap(a: &Gear, b: &Gear, move_a: &dyn Fn(Vec3) -> Vec3) -> f64 {
        let points = points(&a.outline);
        let next = points.iter().cycle().skip(1);
        points
            .iter()
            .zip(next)
            .flat_map(|(p, q)| (0..4).map(move |i| p.lerp(*q, f64::from(i) / 4.0)))
            .map(|p| -b.distance(move_a(Vec3::new(p.x, 0.0, -p.y))))
            .fold(f64::NEG_INFINITY, f64::max)
    }

    #[test]
    fn teeth_roll_on_each_other_without_gap_or_overlap() {
        for (na, nb) in [(8, 40), (12, 12), (17, 60), (30, 8), (6, 200)] {
            let (mut a, b) = (
                Gear::wheel(&teeth(na), 0.0).expect("gear"),
                Gear::wheel(&teeth(nb), 0.0).expect("gear"),
            );
            let distance = f64::from(na + nb) / 2.0;
            let beside = |p: Vec3| p + Vec3::new(distance, 0.0, 0.0);
            let contact = Placed::new(&a, beside, 1.0)
                .meet(&Placed::new(&b, |p| p, 1.0))
                .expect("fit");
            a.turn_by(contact.turn);
            for i in 0..40 {
                // One tooth further in total.
                let angle = f64::from(i) / 40.0 * TAU / f64::from(na);
                let back = -angle * f64::from(na) / f64::from(nb);
                let turned = |p: Vec3| {
                    let p = DVec2::from_angle(a.turn + angle).rotate(DVec2::new(p.x, -p.z));
                    let p = DVec2::from_angle(-back).rotate(p + DVec2::new(distance, 0.0));
                    Vec3::new(p.x, 0.0, -p.y)
                };
                let deep = overlap(&a, &b, &turned);
                // Teeth of small gears are cut back so much that they let go a little early.
                let gap = if na.min(nb) < 10 { 0.03 } else { 0.01 };
                assert!(deep < 0.01 && deep > -gap, "{na} on {nb}, step {i}: {deep}");
            }
        }
    }

    #[test]
    fn wheels_roll_in_rings_and_on_racks() {
        for (na, nb) in [(12, 40), (18, 48), (30, 60)] {
            let mut a = Gear::wheel(&teeth(na), 0.0).expect("gear");
            let b = Gear::ring(&teeth(nb), 0.0, 100.0).expect("ring");
            let distance = f64::from(nb - na) / 2.0;
            let contact = Placed::new(&a, |p| p + Vec3::Z * distance, 1.0)
                .meet(&Placed::new(&b, |p| p, 1.0))
                .expect("fit");
            a.turn_by(contact.turn);
            for i in 0..20 {
                let angle = f64::from(i) / 20.0 * TAU / f64::from(na);
                let back = angle * f64::from(na) / f64::from(nb);
                let turned = |p: Vec3| {
                    let p = DVec2::from_angle(a.turn + angle).rotate(DVec2::new(p.x, -p.z));
                    let p = DVec2::from_angle(-back).rotate(p - DVec2::new(0.0, distance));
                    Vec3::new(p.x, 0.0, -p.y)
                };
                let deep = overlap(&a, &b, &turned);
                assert!(deep.abs() < 0.01, "{na} in {nb}, step {i}: {deep}");
            }
        }
        for count in [9, 10] {
            let mut a = Gear::wheel(&teeth(14), 0.0).expect("gear");
            let b = Gear::rack(&teeth(count), 2.0).expect("rack");
            let contact = Placed::new(&a, |p| p + Vec3::new(1.3, 0.0, -7.0), 1.0)
                .meet(&Placed::new(&b, |p| p, 1.0))
                .expect("fit");
            a.turn_by(contact.turn);
            for i in 0..20 {
                let angle = f64::from(i) / 20.0 * TAU / 14.0;
                let turned = |p: Vec3| {
                    let p = DVec2::from_angle(a.turn + angle).rotate(DVec2::new(p.x, -p.z));
                    // At the bottom of the wheel, teeth move along +X.
                    Vec3::new(p.x + 1.3 - angle * 7.0, 0.0, -p.y - 7.0)
                };
                let deep = overlap(&a, &b, &turned);
                assert!(deep.abs() < 0.01, "rack, step {i}: {deep}");
            }
        }
    }

    #[test]
    fn a_first_gear_can_be_a_rack_a_ring_or_upside_down() {
        let wheel = Gear::wheel(&teeth(15), 20.0).expect("gear");
        let ring = Gear::ring(&teeth(50), 20.0, 40.0).expect("ring");
        let other = Gear::wheel(&teeth(21), -20.0).expect("gear");
        let straight = Gear::wheel(&teeth(15), 0.0).expect("gear");
        let rack = Gear::rack(&teeth(6), 2.0).expect("rack");
        let flipped = |p: Vec3| Vec3::new(p.x, -p.y, -p.z);
        type Place<'a> = &'a dyn Fn(Vec3) -> Vec3;
        let cases: [(Gear, Place<'_>, &Gear); 4] = [
            (ring, &|p| p + Vec3::new(10.5, 1.0, 14.0), &wheel),
            (other.clone(), &|p| p + Vec3::new(0.0, 1.0, 18.0), &wheel),
            (other, &move |p| flipped(p) + Vec3::X * 18.0, &wheel),
            (rack, &|p| p + Vec3::new(0.4, 0.0, 7.5), &straight),
        ];
        for (index, (mut gear, place, fixed)) in cases.into_iter().enumerate() {
            let still = Placed::new(fixed, |p| p, 1.0);
            let contact = Placed::new(&gear, place, 1.0).meet(&still);
            gear.turn_by(contact.map_err(|e| e.1).expect("fit").turn);
            let after = Placed::new(&gear, place, 1.0).meet(&still);
            let off = after.map_err(|e| e.1).expect("fit").off;
            assert!(off.abs() < 1e-9, "case {index}: {off}");
        }
    }
}
