//! Screw threads, and how a rod fits into a hole.

use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

use c3d_core::math::{DVec2, Length};
use serde::Deserialize;

use crate::Vec3;

/// Most ridges along a thread. More would be too fine for any mesh.
const MOST_RIDGES: f64 = 400.0;
const MOST_STARTS: u32 = 16;
/// How much less deep ridges of a hole are than grooves of its rod, as a share.
const SHORTER: f64 = 0.8824;
/// Angle over which ridges of a rod get lower towards a chamfer, until they are gone.
const RUNOUT: f64 = PI * 0.5;
/// Room between flanks in pitches, if not given.
const GAP: f64 = 0.04;
/// Coarse pitches of metric threads, in millimeters.
const METRIC: [(f64, f64); 27] = [
    (1.6, 0.35),
    (2.0, 0.4),
    (2.5, 0.45),
    (3.0, 0.5),
    (3.5, 0.6),
    (4.0, 0.7),
    (5.0, 0.8),
    (6.0, 1.0),
    (8.0, 1.25),
    (10.0, 1.5),
    (12.0, 1.75),
    (14.0, 2.0),
    (16.0, 2.0),
    (18.0, 2.5),
    (20.0, 2.5),
    (22.0, 2.5),
    (24.0, 3.0),
    (27.0, 3.0),
    (30.0, 3.5),
    (33.0, 3.5),
    (36.0, 4.0),
    (39.0, 4.0),
    (42.0, 4.5),
    (45.0, 4.5),
    (48.0, 5.0),
    (56.0, 5.5),
    (64.0, 6.0),
];

/// A thread as written in a recipe.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawThread {
    size: Option<String>,
    diameter: Option<f64>,
    pitch: Option<f64>,
    length: f64,
    #[serde(default)]
    form: Form,
    depth: Option<f64>,
    #[serde(default = "one")]
    starts: u32,
    #[serde(default)]
    left: bool,
    #[serde(default)]
    hole: bool,
    gap: Option<f64>,
    #[serde(default)]
    chamfer: Chamfer,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Form {
    /// Flanks at 60 degrees, as on bolts.
    #[default]
    Metric,
    /// Flanks at 30 degrees, as on lead screws.
    Trapezoid,
}

/// Ends that are cut off at 45 degrees, or widened for a hole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Chamfer {
    #[default]
    Both,
    Top,
    Bottom,
    None,
}

/// A threaded rod along Y, or what to cut for a hole that such a rod fits into.
#[derive(Debug, Clone)]
pub(crate) struct Thread {
    /// Radius at the tops of the ridges, and between them.
    crest: f64,
    root: f64,
    /// Half the width of a ridge there.
    crest_width: f64,
    root_width: f64,
    /// Nominal radius, the same for a rod and its hole.
    radius: f64,
    pitch: f64,
    starts: u32,
    /// Rise per radian counterclockwise as seen from +Y; negative for left-hand threads.
    rise: f64,
    /// Height of the middle of a ridge above the origin, toward +X.
    shift: f64,
    half: f64,
    hole: bool,
    /// Whether the bottom and the top have a chamfer.
    chamfers: [bool; 2],
    /// Radius at which they end. For a rod where the ridges do, to go on evenly into a cylinder
    /// of that size; for a hole a little beyond them, to lead a rod in.
    end: f64,
    /// Height of the middle of a ridge where it stops ahead of a chamfer.
    stop: f64,
    /// Keeps the value a lower bound of the distance.
    slope: f64,
}

impl Thread {
    pub(crate) fn new(raw: &RawThread) -> Result<Self, String> {
        let (diameter, pitch) = match (&raw.size, raw.diameter, raw.pitch) {
            (Some(size), None, None) => parse_size(size)?,
            (None, Some(diameter), Some(pitch)) => (diameter, pitch),
            _ => {
                return Err(
                    "give either `size`, such as \"M8\", \"M8x1\", or \"1/4-20\", or both \
                     `diameter` and `pitch` in meters"
                        .into(),
                )
            }
        };
        for (key, value) in [
            ("diameter", diameter),
            ("pitch", pitch),
            ("length", raw.length),
        ] {
            if value <= 0.0 {
                return Err(format!("`{key}` must be greater than 0, got {value}"));
            }
        }
        if !(1..=MOST_STARTS).contains(&raw.starts) {
            return Err(format!(
                "`starts` must be 1 to {MOST_STARTS}, got {}",
                raw.starts
            ));
        }
        if raw.length > pitch * MOST_RIDGES {
            return Err(format!(
                "over {MOST_RIDGES} ridges, one every {pitch} m; make the thread shorter and the \
                 rest a plain cylinder"
            ));
        }
        // Half a pitch wide at the pitch line, which is this far below the crest.
        let (angle, above, deep) = match raw.form {
            Form::Metric => (30f64.to_radians(), 0.32476, 0.61343),
            Form::Trapezoid => (15f64.to_radians(), 0.25, 0.55),
        };
        let crest_width = pitch * (0.25 - above * angle.tan());
        let steepest = (pitch * 0.48 - crest_width) / angle.tan();
        let depth = raw.depth.unwrap_or(deep * pitch);
        let radius = diameter * 0.5;
        if !(depth > 0.0 && depth <= steepest && depth < radius * 0.6) {
            return Err(format!(
                "the ridges would be {depth:.6} m deep; `depth` must be more than 0 and at most \
                 {:.6} for this `pitch` and `diameter`",
                steepest.min(radius * 0.6)
            ));
        }
        let gap = raw.gap.unwrap_or(GAP * pitch);
        if raw.gap.is_some() && !raw.hole {
            return Err("`gap` belongs to the thread with `\"hole\": true`".into());
        }
        if !(0.0..=pitch * 0.2).contains(&gap) {
            return Err(format!(
                "`gap` must be 0 to {:.6}, a fifth of the pitch, got {gap}",
                pitch * 0.2
            ));
        }
        let mut thread = Self {
            crest: radius,
            root: radius - depth,
            crest_width,
            root_width: crest_width + depth * angle.tan(),
            radius,
            pitch,
            starts: raw.starts,
            rise: pitch * f64::from(raw.starts) / TAU * if raw.left { -1.0 } else { 1.0 },
            shift: 0.0,
            half: raw.length * 0.5,
            hole: raw.hole,
            chamfers: [
                matches!(raw.chamfer, Chamfer::Both | Chamfer::Bottom),
                matches!(raw.chamfer, Chamfer::Both | Chamfer::Top),
            ],
            end: radius - depth,
            stop: 0.0,
            slope: 1.0,
        };
        if raw.hole {
            let wider = gap / angle.cos();
            thread.crest = radius + gap;
            thread.end = radius + gap + depth * 0.4;
            thread.root = (radius - depth * SHORTER).max(radius - depth + gap);
            thread.crest_width += wider - gap * angle.tan();
            thread.root_width = thread.crest_width + (thread.crest - thread.root) * angle.tan();
        }
        let (base, recess) = if raw.hole {
            (pitch * 0.5 - thread.crest_width, thread.end - thread.crest)
        } else {
            (thread.root_width, thread.root - thread.end)
        };
        let left = (pitch * 0.3).min(thread.crest - thread.root);
        thread.stop = thread.half - recess - left + base;
        let sinking = (thread.crest - thread.root) / (thread.root * RUNOUT);
        let steep = thread.rise / thread.root;
        thread.slope = (1.0 + steep.powi(2) + sinking.powi(2)).sqrt().recip();
        Ok(thread)
    }

    /// Distance to the ridges at a radius and a height above the middle of one, without ends.
    ///
    /// For a hole, this looks at the ridges in the wall and turns the distance around.
    fn ridges(&self, radius: f64, height: f64, p: Vec3) -> f64 {
        let half_pitch = self.pitch * 0.5;
        // From the side of what carries the ridges: where they start, how high they are, and
        // half their widths there and at their tops.
        let depth = self.crest - self.root;
        let (out, height, base, top) = if self.hole {
            let widths = (half_pitch - self.crest_width, half_pitch - self.root_width);
            (self.crest - radius, height - half_pitch, widths.0, widths.1)
        } else {
            let widths = (self.root_width, self.crest_width);
            (radius - self.root, height, widths.0, widths.1)
        };
        let nearest = (height / self.pitch).round();
        let ridge = |index: f64| {
            let up = height - index * self.pitch;
            // How far the middle of the ridge is from where it stops, before a chamfer leaves
            // just a sliver of it. That of a rod gets lower up to there.
            let middle = p.y - up;
            let (stop, sunk) = if self.chamfers[usize::from(middle > 0.0)] {
                let turned = (middle.abs() - self.stop) / self.rise.abs();
                let sunk = if self.hole {
                    0.0
                } else {
                    (1.0 + turned / RUNOUT).clamp(0.0, 1.0) * depth
                };
                (radius * turned.clamp(-0.5 * PI, 0.5 * PI).sin(), sunk)
            } else {
                (f64::NEG_INFINITY, 0.0)
            };
            let out = out + sunk;
            let q = DVec2::new(out, up.abs());
            let corners = [
                DVec2::new(depth, 0.0),
                DVec2::new(depth, top),
                DVec2::new(0.0, base),
            ];
            let away = |w: &[DVec2]| {
                let edge = w[1] - w[0];
                let t = ((q - w[0]).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
                (q - w[0] - edge * t).length_squared()
            };
            let sides = corners.windows(2).map(away).fold(f64::INFINITY, f64::min);
            let low = (depth - out.max(0.0)) / depth;
            let inside = out < depth && q.y < top + (base - top) * low;
            (sides.sqrt() * if inside { -1.0 } else { 1.0 }, stop, sunk)
        };
        // Where the nearest one has stopped or is lower, those farther in may go on. All that stopped over
        // a turn ago are at least as far as the axis.
        let inward = -p.y.signum();
        let lead = self.rise.abs() * TAU;
        let middle = (p.y - height + nearest * self.pitch) * p.y.signum();
        let past = ((middle - self.stop - lead) / self.pitch).floor();
        let skipped = if past > 0.0 && self.chamfers[usize::from(p.y > 0.0)] {
            past
        } else {
            0.0
        };
        let mut whole = if skipped > 0.0 { radius } else { f64::INFINITY };
        for step in 0..=self.starts + 2 {
            let index = nearest + inward * (skipped + f64::from(step));
            let (sides, stop, sunk) = ridge(index);
            whole = whole.min(sides.max(stop));
            if sunk <= 0.0 && stop <= 0.0 {
                break;
            }
        }
        let distance = whole.min(out);
        if self.hole {
            -distance
        } else {
            distance
        }
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let flat = DVec2::new(p.x, -p.z);
        let radius = flat.size();
        let height = p.y - self.rise * flat.y.atan2(flat.x) - self.shift;
        let ridges = self.ridges(radius, height, p);
        // Going around the axis leads to another height, which is quicker close to the axis.
        let side = if radius < self.root {
            let slope = (1.0 + (self.rise * 2.0 / radius.max(1e-12)).powi(2))
                .sqrt()
                .recip();
            -(self.root - radius).max((-ridges * slope).min(self.root))
        } else {
            ridges * self.slope
        };
        let end = p.y.abs() - self.half;
        let mut distance = side.max(end);
        for (chamfer, out) in self.chamfers.into_iter().zip([-p.y, p.y]) {
            let beyond = out - self.half;
            distance = match (chamfer, self.hole) {
                (false, _) => distance,
                (true, false) => distance.max((radius - self.end + beyond) * FRAC_1_SQRT_2),
                (true, true) => {
                    distance.min(((radius - self.end - beyond) * FRAC_1_SQRT_2).max(end))
                }
            };
        }
        distance
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let wide = self.crest.max(self.end);
        let half = Vec3::new(wide, self.half, wide);
        (-half, half)
    }

    pub(crate) fn half(&self) -> f64 {
        self.half
    }

    pub(crate) fn smallest_feature(&self) -> f64 {
        // Ridges are half a pitch wide in the middle.
        (self.half * 2.0).min(self.pitch * 0.5)
    }

    /// Reflected in X, Y or Z.
    pub(crate) fn mirrored(&self, axis: usize) -> Self {
        let mut thread = self.clone();
        thread.rise = -self.rise;
        match axis {
            0 => thread.shift += self.rise * TAU * 0.5,
            1 => {
                thread.shift = -self.shift;
                thread.chamfers.reverse();
            }
            _ => {}
        }
        thread
    }

    /// Move the ridges along the axis.
    pub(crate) fn shift_by(&mut self, shift: f64) {
        self.shift += shift;
    }
}

/// Diameter and pitch in meters.
fn parse_size(size: &str) -> Result<(f64, f64), String> {
    let number = |text: &str| text.trim().parse::<f64>().ok().filter(|v| *v > 0.0);
    let text = size.trim();
    let found = if let Some(metric) = text.strip_prefix(['M', 'm']) {
        let (diameter, pitch) = match metric.split_once(['x', 'X', '×']) {
            Some((diameter, pitch)) => (number(diameter), number(pitch)),
            None => {
                let diameter = number(metric);
                let coarse = METRIC.iter().find(|(d, _)| Some(*d) == diameter);
                (diameter, coarse.map(|(_, pitch)| *pitch))
            }
        };
        diameter.zip(pitch).map(|(d, p)| (d * 1e-3, p * 1e-3))
    } else {
        // Inches, and ridges per inch.
        text.rsplit_once('-').and_then(|(diameter, per_inch)| {
            let fraction = |text: &str| match text.split_once('/') {
                Some((a, b)) => Some(number(a)? / number(b)?),
                None => number(text),
            };
            let diameter = match diameter.split_once([' ', '-']) {
                Some((whole, rest)) => number(whole)? + fraction(rest)?,
                None => fraction(diameter)?,
            };
            Some((diameter * 0.0254, 0.0254 / number(per_inch)?))
        })
    };
    found.ok_or_else(|| {
        format!(
            "`size` \"{size}\" is not known. Use a metric one with its usual pitch such as \
             \"M8\", one with a pitch in millimeters such as \"M8x1\", one in inches with ridges \
             per inch such as \"1/4-20\", or `diameter` and `pitch` in meters"
        )
    })
}

/// A thread with its place in the model.
#[derive(Debug, Clone)]
pub(crate) struct PlacedThread {
    thread: Thread,
    pub center: Vec3,
    /// Unit vectors.
    pub axis: Vec3,
    right: Vec3,
    up: Vec3,
    scale: f64,
}

impl PlacedThread {
    pub(crate) fn new(thread: &Thread, place: impl Fn(Vec3) -> Vec3, scale: f64) -> Self {
        let center = place(Vec3::ZERO);
        let direction = |v: Vec3| (place(v) - center) / scale;
        Self {
            thread: thread.clone(),
            center,
            axis: direction(Vec3::Y),
            right: direction(Vec3::X),
            up: direction(-Vec3::Z),
            scale,
        }
    }

    pub(crate) fn is_hole(&self) -> bool {
        self.thread.hole
    }

    pub(crate) fn pitch(&self) -> f64 {
        self.thread.pitch * self.scale
    }

    /// Way along the axis per radian, positive if it goes toward where the axis of the turn
    /// points, as for right-hand threads.
    pub(crate) fn rise(&self) -> f64 {
        self.thread.rise * self.scale
    }

    /// Whether a line is the axis of the thread.
    pub(crate) fn is_about(&self, at: Vec3, axis: Vec3) -> bool {
        let away = at - self.center;
        let beside = away - self.axis * away.dot(self.axis);
        axis.dot(self.axis).abs() > 1.0 - 1e-6
            && beside.length() < 0.02 * self.thread.pitch * self.scale
    }

    /// Whether one is a rod and the other a hole of the same size on the same axis.
    pub(crate) fn mates(&self, other: &Self) -> bool {
        let radius = self.thread.radius * self.scale;
        let close = radius - other.thread.radius * other.scale;
        self.thread.hole != other.thread.hole
            && self.is_about(other.center, other.axis)
            && close.abs() < 0.3 * self.thread.pitch * self.scale
    }

    /// Length of the gap between two threads on the same axis, 0 if one is in the other.
    pub(crate) fn apart(&self, other: &Self) -> f64 {
        let between = (other.center - self.center).dot(self.axis).abs();
        (between - self.thread.half * self.scale - other.thread.half * other.scale).max(0.0)
    }

    /// Why a rod cannot be screwed into a hole that it otherwise matches.
    pub(crate) fn misfit(&self, other: &Self) -> Option<String> {
        let pitches = [self, other].map(|t| t.thread.pitch * t.scale);
        let rises = [self.rise(), other.rise()];
        if (pitches[0] - pitches[1]).abs() > 1e-4 * pitches[0] {
            return Some(format!(
                "their pitches are {:.6} and {:.6} m",
                pitches[0], pitches[1]
            ));
        }
        if rises[0] * rises[1] < 0.0 {
            return Some("one of them is left-handed".into());
        }
        let starts = rises.map(|rise| (rise.abs() * TAU / pitches[0]).round());
        (starts[0] != starts[1])
            .then(|| format!("they have {} and {} `starts`", starts[0], starts[1]))
    }

    /// How far to shift the ridges of this thread in its own space, for them to lie on those
    /// of the other.
    pub(crate) fn shift_onto(&self, other: &Self) -> f64 {
        let away = self.center - other.center;
        let angle = self.right.dot(other.up).atan2(self.right.dot(other.right));
        let along = away.dot(other.axis);
        // Of the other, this is how high above its ridge the middle of this one is, toward
        // the right of this one.
        let above = along - other.rise() * angle - other.thread.shift * other.scale;
        let same_way = self.axis.dot(other.axis).signum();
        let pitch = self.thread.pitch;
        let shift = -above * same_way / self.scale - self.thread.shift;
        shift - (shift / pitch).round() * pitch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_core::math::DQuat;

    fn thread(json: serde_json::Value) -> Result<Thread, String> {
        Thread::new(&serde_json::from_value(json).unwrap())
    }

    fn points() -> impl Iterator<Item = Vec3> {
        (0..4000).map(|i| {
            let f = |m: i32| f64::from(i % m) / f64::from(m) * 2.0 - 1.0;
            Vec3::new(f(47) * 0.006, f(43) * 0.007, f(13) * 0.006)
        })
    }

    #[test]
    fn sizes_have_their_usual_pitch() {
        let close = |size: &str, diameter: f64, pitch: f64| {
            let (d, p) = parse_size(size).unwrap();
            assert!(
                (d - diameter).abs() < 1e-9 && (p - pitch).abs() < 1e-9,
                "{size}"
            );
        };
        close("M8", 0.008, 0.00125);
        close("m8x1", 0.008, 0.001);
        close("M2.5", 0.0025, 0.00045);
        close("1/4-20", 0.00635, 0.00127);
        close("1 1/2-6", 0.0381, 0.0254 / 6.0);
        for wrong in ["M9", "8", "M", "1/0-20", "Mx1", "M8x0"] {
            assert!(parse_size(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn values_are_lower_bounds() {
        let forms = [
            serde_json::json!({"size": "M8", "length": 0.01}),
            serde_json::json!({"size": "M8", "length": 0.01, "hole": true}),
            serde_json::json!({"diameter": 0.008, "pitch": 0.002, "length": 0.01, "starts": 4,
                "form": "trapezoid", "left": true}),
        ];
        for form in forms {
            let thread = thread(form).unwrap();
            for (i, p) in points().enumerate() {
                let f = |m: usize| (i % m) as f64 / m as f64 - 0.5;
                let step = Vec3::new(f(7), f(11), f(5)) * 0.001;
                let change = (thread.distance(p + step) - thread.distance(p)).abs();
                assert!(change <= step.length() * 1.02, "{p} {step} {change}");
            }
        }
    }

    #[test]
    fn a_rod_goes_through_its_hole_when_turned() {
        for (left, starts) in [(false, 1), (true, 1), (false, 2)] {
            let rod = thread(serde_json::json!({"size": "M8", "length": 0.01,
                "left": left, "starts": starts}))
            .unwrap();
            let hole = thread(
                serde_json::json!({"size": "M8", "length": 0.008, "hole": true,
                "left": left, "starts": starts, "chamfer": "none"}),
            )
            .unwrap();
            // The rod is upside down, turned, and somewhere along the axis.
            let pose = DQuat::from_rotation_y(0.7) * DQuat::from_rotation_x(std::f64::consts::PI);
            let at = Vec3::new(0.0, 0.00137, 0.0);
            let mut rod = rod;
            let placed = PlacedThread::new(&rod, |p| pose * p + at, 1.0);
            let fixed = PlacedThread::new(&hole, |p| p, 1.0);
            assert!(placed.mates(&fixed) && placed.misfit(&fixed).is_none());
            rod.shift_by(placed.shift_onto(&fixed));
            for turn in [0.0, 1.0, 2.5] {
                let lift = Vec3::Y * (fixed.rise() * turn);
                let (mut closest, mut inside) = (f64::INFINITY, 0);
                for p in points().filter(|p| p.y.abs() < 0.003) {
                    let back = DQuat::from_rotation_y(-turn) * (p - lift);
                    if rod.distance(pose.conjugate() * (back - at)) < 0.0 {
                        inside += 1;
                        closest = closest.min(-hole.distance(p));
                    }
                }
                assert!(inside > 100 && closest > 0.0, "{turn}: {closest}");
            }
        }
    }

    #[test]
    fn ridges_of_a_rod_end_evenly() {
        let rod = thread(serde_json::json!({"form": "trapezoid", "diameter": 0.016,
            "pitch": 0.004, "depth": 0.002, "length": 0.03}))
        .unwrap();
        // The surface over the core, followed along a ridge to the end, has no step there.
        let height = |angle: f64| {
            let y = rod.rise * angle;
            let out = Vec3::new(angle.cos(), 0.0, -angle.sin());
            let (mut low, mut high) = (0.005, 0.009);
            for _ in 0..40 {
                let middle = (low + high) * 0.5;
                if rod.distance(out * middle + Vec3::Y * y) < 0.0 {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            low
        };
        let last = (rod.half / rod.rise * 100.0) as usize;
        let heights: Vec<f64> = (0..last).map(|i| height(i as f64 * 0.01)).collect();
        assert!((heights[0] - 0.008).abs() < 1e-6, "{}", heights[0]);
        let end = heights[last - 1];
        // The chamfer is as far above the core as this is from the end.
        assert!((0.0..rod.rise * 0.02).contains(&(end - 0.006)), "{end}");
        for pair in heights.windows(2) {
            let down = pair[0] - pair[1];
            assert!((-1e-9..2e-5).contains(&down), "{down}");
        }
    }

    #[test]
    fn mirrored_threads_turn_the_other_way() {
        let thread = thread(serde_json::json!({"size": "M8", "length": 0.01,
            "chamfer": "top"}))
        .unwrap();
        for axis in 0..3 {
            let mirrored = thread.mirrored(axis);
            for p in points() {
                let mut other = p;
                other[axis] = -other[axis];
                assert!((mirrored.distance(other) - thread.distance(p)).abs() < 1e-12);
            }
        }
    }
}
