use std::f64::consts::{PI, TAU};

use c3d_core::math::{DMat4, DQuat, DVec3};
use serde::Deserialize;

use crate::{Interpolation, Track, MAX_DURATION};

/// Accepted miss as a share of the chain's reach, and in radians for `aim`.
const TOLERANCE: f64 = 2e-4;
const AIM_TOLERANCE: f64 = 0.005;
const SAMPLES_PER_SECOND: f64 = 30.0;
const MIN_SAMPLES: f64 = 24.0;
/// Times between samples are halved up to this gap where joints turn fast.
const MIN_GAP: f64 = 1e-3;
/// Largest turn of a joint between two samples; more within `MIN_GAP` is a jump.
const MAX_TURN: f64 = PI / 4.0;
const MAX_SAMPLES: usize = 40_000;
/// Pull towards the rest pose. It picks one pose among many that reach the
/// goal, and is far too weak to move the point noticeably.
const REST_PULL: f64 = 1e-3;

/// A rigid body for [`solve`], described with every joint at 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// Name for messages.
    pub name: String,
    /// Index of the link that carries this one.
    pub parent: Option<usize>,
    /// How the link moves against its parent.
    pub joint: Option<LinkJoint>,
}

/// Joint of a [`Link`].
#[derive(Debug, Clone, PartialEq)]
pub struct LinkJoint {
    /// Turns about the axis, or else slides along it.
    pub turns: bool,
    /// A point on the axis.
    pub at: DVec3,
    /// Unit axis; for sliding joints its length is the travel per unit.
    pub axis: DVec3,
    /// Allowed values in radians or meters.
    pub limits: Option<[f64; 2]>,
    /// Value when no track moves the joint and no goal may.
    pub position: f64,
}

/// Where a point of a part should be over time, as an author writes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reach {
    /// The point that is moved.
    pub point: Option<[f64; 3]>,
    /// `[seconds, [x, y, z]]` pairs.
    pub keys: Option<Vec<(f64, [f64; 3])>>,
    /// Walking motion instead of keys.
    pub stride: Option<Stride>,
    /// How the point moves between keys.
    pub ease: Option<Interpolation>,
    /// Direction the part should keep.
    pub aim: Option<Aim>,
    /// First part of the chain that may move; all carriers may by default.
    pub from: Option<String>,
}

/// Direction constraint of a [`Reach`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Aim {
    /// Direction fixed to the part.
    pub axis: [f64; 3],
    /// Where it should point.
    pub toward: Option<[f64; 3]>,
}

/// Foot motion: slide back at constant speed on the ground, swing forward in an arc.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stride {
    /// How far the foot swings forward.
    pub step: [f64; 3],
    /// Highest point of the swing above the ground.
    pub lift: [f64; 3],
    /// Share of the cycle spent on the ground.
    #[serde(default = "half")]
    pub ground: f64,
    /// Whole steps per clip.
    #[serde(default = "one")]
    pub cycles: u32,
    /// Head start in degrees.
    #[serde(default)]
    pub phase: f64,
}

fn half() -> f64 {
    0.5
}

fn one() -> u32 {
    1
}

/// A checked [`Reach`], tied to a link.
#[derive(Debug, Clone, PartialEq)]
pub struct Goal {
    link: usize,
    from: Option<usize>,
    point: DVec3,
    aim: Option<(DVec3, DVec3)>,
    path: Path,
}

#[derive(Debug, Clone, PartialEq)]
enum Path {
    Keys([Track<()>; 3]),
    Stride(Stride),
}

impl Reach {
    /// Check the motion and tie it to `link`.
    ///
    /// `place` turns `point` and `aim.axis` into coordinates with every joint at 0.
    pub fn goal(
        &self,
        link: usize,
        from: Option<usize>,
        point: [f64; 3],
        place: DMat4,
        duration: f64,
    ) -> Result<Goal, String> {
        if !(duration > 0.0 && duration <= MAX_DURATION) {
            return Err(format!(
                "`duration` must be above 0 and at most {MAX_DURATION} seconds"
            ));
        }
        let finite = |v: &[f64; 3]| v.iter().all(|v| v.is_finite() && v.abs() < 1e6);
        let path = match (&self.keys, &self.stride) {
            (Some(keys), None) => {
                let interpolation = self.ease.unwrap_or_default();
                if interpolation == Interpolation::Step {
                    return Err("`ease` must be `smooth` or `linear` for `reach`".into());
                }
                if keys.is_empty() || keys.len() > MAX_SAMPLES / 4 {
                    return Err(format!("expected 1 to {} keys", MAX_SAMPLES / 4));
                }
                if let Some((time, _)) = keys.iter().find(|(t, _)| !(0.0..=duration).contains(t)) {
                    return Err(format!(
                        "key at {time} s is outside the clip, which lasts {duration} s"
                    ));
                }
                if keys.windows(2).any(|w| w[1].0 - w[0].0 < MIN_GAP) {
                    return Err("key times must increase by at least 0.001 s".into());
                }
                if !keys.iter().all(|(_, p)| finite(p)) {
                    return Err("positions are out of range".into());
                }
                Path::Keys([0, 1, 2].map(|axis| Track {
                    target: (),
                    interpolation,
                    keys: keys.iter().map(|(t, p)| [*t, p[axis]]).collect(),
                }))
            }
            (None, Some(stride)) => {
                if self.ease.is_some() {
                    return Err("`ease` only applies to `keys`".into());
                }
                if !(0.1..=0.9).contains(&stride.ground) {
                    return Err("`ground` must be 0.1 to 0.9".into());
                }
                if !(1..=1000).contains(&stride.cycles) {
                    return Err("`cycles` must be 1 to 1000".into());
                }
                if !finite(&stride.step) || !finite(&stride.lift) || !stride.phase.is_finite() {
                    return Err("`stride` values are out of range".into());
                }
                Path::Stride(stride.clone())
            }
            _ => return Err("give either `keys` or `stride` in `reach`".into()),
        };
        let aim = match &self.aim {
            None => None,
            Some(aim) => {
                let unit = |v: [f64; 3]| {
                    let v = DVec3::from(v).try_normalize();
                    v.ok_or("`aim` directions must not be zero".to_string())
                };
                let axis = place.transform_vector3(unit(aim.axis)?).normalize();
                let toward = aim.toward.map(unit).transpose()?.unwrap_or(axis);
                Some((axis, toward))
            }
        };
        if !finite(&point) {
            return Err("`point` is out of range".into());
        }
        Ok(Goal {
            link,
            from,
            point: place.transform_point3(point.into()),
            aim,
            path,
        })
    }
}

impl Goal {
    fn position(&self, time: f64, duration: f64) -> DVec3 {
        match &self.path {
            Path::Keys(axes) => {
                DVec3::from_array([0, 1, 2].map(|i| axes[i].sample(time, duration)))
            }
            Path::Stride(stride) => {
                let turn = f64::from(stride.cycles) * time / duration + stride.phase / 360.0;
                // Rounding must not turn the end of a cycle into its start and back.
                let u = (turn + 1e-9).rem_euclid(1.0);
                let g = stride.ground;
                let (along, up) = if u < g {
                    (0.5 - u / g, 0.0)
                } else {
                    let s = (u - g) / (1.0 - g);
                    let (s2, s3) = (s * s, s * s * s);
                    // Leaves and meets the ground at the speed of the ground.
                    let speed = -(1.0 - g) / g;
                    let along = -0.5 + 3.0 * s2 - 2.0 * s3 + speed * (2.0 * s3 - 3.0 * s2 + s);
                    (along, (PI * s).sin().powi(2))
                };
                self.point + DVec3::from(stride.step) * along + DVec3::from(stride.lift) * up
            }
        }
    }

    /// Times where the motion changes abruptly.
    fn corners(&self, duration: f64) -> Vec<f64> {
        match &self.path {
            Path::Keys(axes) => axes[0].keys.iter().map(|k| k[0]).collect(),
            Path::Stride(stride) => {
                let cycles = f64::from(stride.cycles);
                (0..=stride.cycles + 1)
                    .flat_map(|cycle| {
                        let start = f64::from(cycle) - (stride.phase / 360.0).rem_euclid(1.0);
                        [start, start + stride.ground]
                    })
                    .map(|turn| turn / cycles * duration)
                    .collect()
            }
        }
    }
}

/// Find joint values that take every goal's point along its path.
///
/// Joints with a track in `tracks` follow it; the others on the way from a
/// goal's link up to its `from` are free. Goals that share joints are met together.
/// Fails if a goal is out of reach or joints would have to jump.
pub fn solve(
    links: &[Link],
    tracks: &[Track<usize>],
    goals: &[Goal],
    duration: f64,
) -> Result<Vec<Track<usize>>, String> {
    let chain = Chain::new(links, tracks, goals, duration)?;
    let mut times: Vec<f64> = {
        let count = (duration * SAMPLES_PER_SECOND).ceil().max(MIN_SAMPLES);
        (0..=count as usize)
            .map(|i| duration * (i as f64 / count))
            .chain(goals.iter().flat_map(|goal| goal.corners(duration)))
            .chain(tracks.iter().flat_map(|t| t.keys.iter().map(|k| k[0])))
            .filter(|t| (0.0..=duration).contains(t))
            .collect()
    };
    times.sort_by(f64::total_cmp);
    times.dedup_by(|b, a| *b - *a < MIN_GAP * 0.1);
    *times.last_mut().expect("samples") = duration;
    if times.len() > MAX_SAMPLES {
        return Err("the clip has too many keys to solve".into());
    }

    let mut frames: Vec<(f64, Vec<f64>)> = vec![(0.0, chain.first_pose()?)];
    for time in times.into_iter().skip(1) {
        // Between two samples joints move evenly. Where that would take the point
        // off its path, sample more finely.
        let mut pending = vec![time];
        while let Some(&next) = pending.last() {
            let (before, pose) = frames.last().expect("frames");
            let solved = chain.follow(next, pose)?;
            let middle = (before + next) / 2.0;
            let halfway: Vec<f64> = pose
                .iter()
                .zip(&solved)
                .map(|(a, b)| (a + b) / 2.0)
                .collect();
            let turned = (0..pose.len())
                .filter(|i| chain.joint(*i).turns)
                .map(|i| (solved[i] - pose[i]).abs())
                .fold(0.0, f64::max);
            if turned <= MAX_TURN && chain.miss(&halfway, middle).0 <= 2.0 {
                frames.push((next, solved));
                pending.pop();
            } else if next - before < MIN_GAP {
                return Err(format!(
                    "joints would have to jump at {next:.3} s. The path probably passes too close \
                     to a joint's axis or a fully stretched pose; move it away from there"
                ));
            } else {
                pending.push(middle);
            }
            if frames.len() > MAX_SAMPLES {
                return Err("the motion is too fast to solve".into());
            }
        }
    }
    // Close loops exactly.
    let first = frames[0].1.clone();
    let last = &mut frames.last_mut().expect("frames").1;
    if first
        .iter()
        .zip(last.iter())
        .all(|(a, b)| (a - b).abs() < 1e-3)
    {
        *last = first;
    }
    let tracks = chain.free.iter().enumerate().map(|(i, link)| Track {
        target: *link,
        interpolation: Interpolation::Linear,
        keys: frames.iter().map(|(t, pose)| [*t, pose[i]]).collect(),
    });
    Ok(tracks.collect())
}

struct Chain<'a> {
    links: &'a [Link],
    tracks: &'a [Track<usize>],
    goals: &'a [Goal],
    duration: f64,
    /// Links to place, carriers first.
    order: Vec<usize>,
    /// Links whose joints are solved for.
    free: Vec<usize>,
    /// For each goal, which free joints move it.
    moves: Vec<Vec<bool>>,
    /// Typical distance from joints to points; errors are measured against it.
    scale: f64,
}

struct Placed {
    poses: Vec<DMat4>,
    /// Goal points, then errors relative to the tolerances.
    points: Vec<DVec3>,
    aims: Vec<DVec3>,
}

impl<'a> Chain<'a> {
    fn new(
        links: &'a [Link],
        tracks: &'a [Track<usize>],
        goals: &'a [Goal],
        duration: f64,
    ) -> Result<Self, String> {
        let mut order: Vec<usize> = Vec::new();
        let mut free: Vec<usize> = Vec::new();
        let mut chains = Vec::new();
        for goal in goals {
            let name = &links[goal.link].name;
            let mut carriers = Vec::new();
            let mut next = Some(goal.link);
            while let Some(link) = next {
                if carriers.len() > links.len() {
                    return Err(format!("`{name}` carries itself"));
                }
                carriers.push(link);
                next = links[link].parent;
            }
            let end = match goal.from {
                None => carriers.len(),
                Some(from) => {
                    let found = carriers.iter().position(|link| *link == from);
                    found.ok_or_else(|| {
                        format!("`from`: `{}` does not carry `{name}`", links[from].name)
                    })? + 1
                }
            };
            let movable: Vec<usize> = carriers[..end]
                .iter()
                .copied()
                .filter(|link| links[*link].joint.is_some())
                .filter(|link| tracks.iter().all(|track| track.target != *link))
                .collect();
            if movable.is_empty() {
                return Err(format!(
                    "nothing can move `{name}`: neither it nor the parts carrying it have a \
                     joint without its own track"
                ));
            }
            for link in &movable {
                if !free.contains(link) {
                    free.push(*link);
                }
            }
            for link in carriers.iter().rev() {
                if !order.contains(link) {
                    order.push(*link);
                }
            }
            chains.push(carriers);
        }
        let moves = chains
            .iter()
            .map(|chain| free.iter().map(|link| chain.contains(link)).collect())
            .collect();
        let scale = goals
            .iter()
            .flat_map(|goal| {
                free.iter()
                    .filter_map(|link| links[*link].joint.as_ref())
                    .filter(|joint| joint.turns)
                    .map(|joint| joint.at.distance(goal.point))
            })
            .fold(0.0, f64::max);
        // Chains of sliding joints only have no size of their own.
        let scale = if scale > 1e-6 { scale } else { 1.0 };
        Ok(Self {
            links,
            tracks,
            goals,
            duration,
            order,
            free,
            moves,
            scale,
        })
    }

    fn joint(&self, index: usize) -> &LinkJoint {
        let joint = self.links[self.free[index]].joint.as_ref();
        joint.expect("free links have joints")
    }

    fn limits(&self, index: usize) -> [f64; 2] {
        let limits = self.joint(index).limits;
        limits.unwrap_or([f64::NEG_INFINITY, f64::INFINITY])
    }

    /// Size of a joint value in radians, or in shares of the scale.
    fn weight(&self, index: usize) -> f64 {
        if self.joint(index).turns {
            1.0
        } else {
            1.0 / self.scale
        }
    }

    fn place(&self, pose: &[f64], time: f64) -> Placed {
        let mut poses = vec![DMat4::IDENTITY; self.links.len()];
        for &link in &self.order {
            let carrier = self.links[link]
                .parent
                .map_or(DMat4::IDENTITY, |p| poses[p]);
            poses[link] = match &self.links[link].joint {
                None => carrier,
                Some(joint) => {
                    let value = if let Some(i) = self.free.iter().position(|f| *f == link) {
                        pose[i]
                    } else if let Some(track) = self.tracks.iter().find(|t| t.target == link) {
                        track.sample(time, self.duration)
                    } else {
                        joint.position
                    };
                    carrier
                        * if joint.turns {
                            DMat4::from_translation(joint.at)
                                * DMat4::from_quat(DQuat::from_axis_angle(joint.axis, value))
                                * DMat4::from_translation(-joint.at)
                        } else {
                            DMat4::from_translation(joint.axis * value)
                        }
                }
            };
        }
        let points = self
            .goals
            .iter()
            .map(|g| poses[g.link].transform_point3(g.point));
        let aims = self.goals.iter().map(|g| {
            g.aim.map_or(DVec3::ZERO, |(axis, _)| {
                poses[g.link].transform_vector3(axis).normalize()
            })
        });
        Placed {
            points: points.collect(),
            aims: aims.collect(),
            poses,
        }
    }

    /// Largest miss as a multiple of the tolerance, and the goal that misses.
    fn miss(&self, pose: &[f64], time: f64) -> (f64, usize) {
        let placed = self.place(pose, time);
        let mut worst = (0.0, 0);
        for (i, goal) in self.goals.iter().enumerate() {
            let target = goal.position(time, self.duration);
            let mut miss = placed.points[i].distance(target) / (self.scale * TOLERANCE);
            if let Some((_, toward)) = goal.aim {
                miss = miss.max(placed.aims[i].distance(toward) / AIM_TOLERANCE);
            }
            if miss > worst.0 {
                worst = (miss, i);
            }
        }
        worst
    }

    /// Pose at the start: the closest to rest among those that several guesses lead to.
    fn first_pose(&self) -> Result<Vec<f64>, String> {
        self.search(0.0, None)
    }

    fn follow(&self, time: f64, pose: &[f64]) -> Result<Vec<f64>, String> {
        let solved = self.settle(pose.to_vec(), time, &[REST_PULL]);
        if self.miss(&solved, time).0 <= 1.0 {
            return Ok(solved);
        }
        self.search(time, Some(pose))
    }

    fn search(&self, time: f64, near: Option<&[f64]>) -> Result<Vec<f64>, String> {
        let from = near.map_or_else(|| vec![0.0; self.free.len()], <[f64]>::to_vec);
        let mut best: Option<(f64, f64, Vec<f64>)> = None;
        for guess in 0..24 {
            let start = (0..from.len())
                .map(|i| {
                    if guess == 0 {
                        return from[i];
                    }
                    // Evenly scattered and the same on every run. Early guesses stay close.
                    let golden = (guess as f64 * 0.618_034 + i as f64 * 0.414_214).fract();
                    let spread = (guess as f64 / 8.0).min(1.0);
                    let [low, high] = self.limits(i);
                    let span = if self.joint(i).turns { PI } else { self.scale };
                    let (low, high) = (low.max(from[i] - span), high.min(from[i] + span));
                    from[i] + ((low + (high - low) * golden) - from[i]) * spread
                })
                .collect();
            // A firm pull at first finds relaxed poses, but can undo a needed large turn.
            let pulls: &[f64] = match guess % 3 {
                0 => &[0.1, 0.01, REST_PULL],
                1 => &[REST_PULL],
                _ => &[REST_PULL * REST_PULL],
            };
            let pose = self.settle(start, time, pulls);
            let miss = self.miss(&pose, time).0.max(1.0);
            let away = (0..pose.len())
                .map(|i| ((pose[i] - from[i]) * self.weight(i)).powi(2))
                .sum::<f64>();
            let better = best.as_ref().is_none_or(|(best_miss, best_away, _)| {
                miss < best_miss * 0.999 || (miss <= *best_miss && away < best_away - 1e-6)
            });
            if better {
                best = Some((miss, away, pose));
            }
        }
        let (miss, _, pose) = best.expect("guesses");
        if miss <= 1.0 {
            return Ok(pose);
        }
        Err(self.explain(&pose, time))
    }

    fn explain(&self, pose: &[f64], time: f64) -> String {
        let (_, index) = self.miss(pose, time);
        let goal = &self.goals[index];
        let placed = self.place(pose, time);
        let target = goal.position(time, self.duration);
        let gap = placed.points[index].distance(target);
        let mut message = format!(
            "`{}` cannot reach [{:.4}, {:.4}, {:.4}] at {time:.3} s; it gets within {gap:.4} m",
            self.links[goal.link].name, target.x, target.y, target.z
        );
        if let Some((_, toward)) = goal.aim {
            let off = placed.aims[index].angle_between(toward).to_degrees();
            message += &format!(" and {off:.1} degrees of its `aim`");
        }
        let stuck: Vec<String> = (0..pose.len())
            .filter(|i| self.moves[index][*i])
            .filter(|i| {
                let [low, high] = self.limits(*i);
                let slack = 1e-4 / self.weight(*i);
                pose[*i] - low < slack || high - pose[*i] < slack
            })
            .map(|i| {
                let unit = if self.joint(i).turns { 180.0 / PI } else { 1.0 };
                let name = &self.links[self.free[i]].name;
                format!("`{name}` ({:.4})", pose[i] * unit)
            })
            .collect();
        if !stuck.is_empty() {
            message += &format!(". Joints at their limits: {}", stuck.join(", "));
        }
        message
    }

    /// Squared error, and its derivatives as normal equations if wanted.
    fn cost(
        &self,
        pose: &[f64],
        time: f64,
        pull: f64,
        mut normal: Option<(&mut [f64], &mut [f64])>,
    ) -> f64 {
        let n = pose.len();
        let placed = self.place(pose, time);
        let mut cost = 0.0;
        let mut add = |error: DVec3, slopes: &[DVec3]| {
            cost += error.length_squared();
            if let Some((matrix, gradient)) = &mut normal {
                for a in 0..n {
                    gradient[a] += slopes[a].dot(error);
                    for b in 0..n {
                        matrix[a * n + b] += slopes[a].dot(slopes[b]);
                    }
                }
            }
        };
        let axes: Vec<(DVec3, DVec3)> = (0..n)
            .map(|i| {
                let joint = self.joint(i);
                let carrier = self.links[self.free[i]].parent;
                let pose = carrier.map_or(DMat4::IDENTITY, |p| placed.poses[p]);
                (
                    pose.transform_vector3(joint.axis),
                    pose.transform_point3(joint.at),
                )
            })
            .collect();
        for (g, goal) in self.goals.iter().enumerate() {
            let slopes = |turning: &dyn Fn(DVec3, DVec3) -> DVec3, sliding: f64| -> Vec<DVec3> {
                (0..n)
                    .map(|i| match (self.moves[g][i], self.joint(i).turns) {
                        (false, _) => DVec3::ZERO,
                        (true, true) => turning(axes[i].0, axes[i].1),
                        (true, false) => axes[i].0 * sliding,
                    })
                    .collect()
            };
            let point = placed.points[g];
            let error = (point - goal.position(time, self.duration)) / self.scale;
            add(
                error,
                &slopes(
                    &|axis, at| axis.cross(point - at) / self.scale,
                    1.0 / self.scale,
                ),
            );
            if let Some((_, toward)) = goal.aim {
                let aim = placed.aims[g];
                add(aim - toward, &slopes(&|axis, _| axis.cross(aim), 0.0));
            }
        }
        for i in 0..n {
            let weight = pull * self.weight(i);
            // Whole turns are not a detour.
            let turns = if self.joint(i).turns {
                (pose[i] / TAU).round() * TAU
            } else {
                0.0
            };
            let turns = if self.joint(i).limits.is_some() {
                0.0
            } else {
                turns
            };
            let away = (pose[i] - turns) * weight;
            cost += away * away;
            if let Some((matrix, gradient)) = &mut normal {
                gradient[i] += away * weight;
                matrix[i * n + i] += weight * weight;
            }
        }
        cost
    }

    /// Levenberg-Marquardt within the joint limits.
    fn settle(&self, mut pose: Vec<f64>, time: f64, pulls: &[f64]) -> Vec<f64> {
        let n = pose.len();
        for (i, value) in pose.iter_mut().enumerate() {
            let [low, high] = self.limits(i);
            *value = value.clamp(low, high);
        }
        for &pull in pulls {
            let mut damping = 1e-6;
            for _ in 0..80 {
                let (mut matrix, mut gradient) = (vec![0.0; n * n], vec![0.0; n]);
                let cost = self.cost(&pose, time, pull, Some((&mut matrix, &mut gradient)));
                // Joints pressed against a limit stay there.
                let held: Vec<bool> = (0..n)
                    .map(|i| {
                        let [low, high] = self.limits(i);
                        (pose[i] <= low && gradient[i] > 0.0)
                            || (pose[i] >= high && gradient[i] < 0.0)
                    })
                    .collect();
                let mut moved = 0.0;
                while damping < 1e8 {
                    let step = damped_step(&matrix, &gradient, &held, damping);
                    let next: Vec<f64> = (0..n)
                        .map(|i| {
                            let [low, high] = self.limits(i);
                            let most = 0.7 / self.weight(i);
                            (pose[i] - step[i].clamp(-most, most)).clamp(low, high)
                        })
                        .collect();
                    if self.cost(&next, time, pull, None) < cost {
                        moved = (0..n)
                            .map(|i| ((next[i] - pose[i]) * self.weight(i)).abs())
                            .fold(0.0, f64::max);
                        pose = next;
                        damping = (damping * 0.1).max(1e-12);
                        break;
                    }
                    damping *= 10.0;
                }
                if moved < 1e-9 {
                    break;
                }
            }
        }
        pose
    }
}

/// Solve `(matrix + damping) * step = gradient`, with no step for held joints.
fn damped_step(matrix: &[f64], gradient: &[f64], held: &[bool], damping: f64) -> Vec<f64> {
    let n = gradient.len();
    let mut a = matrix.to_vec();
    let mut b = gradient.to_vec();
    for i in 0..n {
        if held[i] {
            for j in 0..n {
                a[i * n + j] = 0.0;
                a[j * n + i] = 0.0;
            }
            a[i * n + i] = 1.0;
            b[i] = 0.0;
        } else {
            a[i * n + i] += damping * (matrix[i * n + i] + 1e-3);
        }
    }
    // The matrix is symmetric and positive, so no pivoting is needed.
    for i in 0..n {
        for row in i + 1..n {
            let factor = a[row * n + i] / a[i * n + i];
            for column in i..n {
                a[row * n + column] -= factor * a[i * n + column];
            }
            b[row] -= factor * b[i];
        }
    }
    for i in (0..n).rev() {
        let known: f64 = (i + 1..n).map(|j| a[i * n + j] * b[j]).sum();
        b[i] = (b[i] - known) / a[i * n + i];
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hinge(at: [f64; 3], axis: DVec3, limits: Option<[f64; 2]>) -> Option<LinkJoint> {
        Some(LinkJoint {
            turns: true,
            at: at.into(),
            axis,
            limits,
            position: 0.0,
        })
    }

    fn link(name: &str, parent: Option<usize>, joint: Option<LinkJoint>) -> Link {
        Link {
            name: name.into(),
            parent,
            joint,
        }
    }

    /// Two bars of length 1 hanging straight down, the knee bending one way only,
    /// and a foot without a joint.
    fn leg() -> Vec<Link> {
        vec![
            link("thigh", None, hinge([0.0; 3], DVec3::X, None)),
            link(
                "shin",
                Some(0),
                hinge([0.0, -1.0, 0.0], DVec3::X, Some([0.0, 2.5])),
            ),
            link("foot", Some(1), None),
        ]
    }

    fn goal(link: usize, point: [f64; 3], reach: serde_json::Value, duration: f64) -> Goal {
        let reach: Reach = serde_json::from_value(reach).expect("reach");
        reach
            .goal(link, None, point, DMat4::IDENTITY, duration)
            .expect("goal")
    }

    /// Worst distance between path and point, checked between the samples too.
    fn worst(links: &[Link], tracks: &[Track<usize>], goal: &Goal, duration: f64) -> f64 {
        (0..=997)
            .map(|i| duration * f64::from(i) / 997.0)
            .map(|time| {
                // Independent of the solver: compose the joints by hand.
                let mut point = goal.point;
                let mut next = Some(goal.link);
                while let Some(link) = next {
                    let track = tracks.iter().find(|t| t.target == link);
                    if let (Some(joint), Some(track)) = (&links[link].joint, track) {
                        let value = track.sample(time, duration);
                        point = if joint.turns {
                            joint.at
                                + DQuat::from_axis_angle(joint.axis, value) * (point - joint.at)
                        } else {
                            point + joint.axis * value
                        };
                    }
                    next = links[link].parent;
                }
                point.distance(goal.position(time, duration))
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_straight_leg_bends_the_allowed_way() {
        let path = json!({ "keys": [[0, [0, -1.9, 0]], [1, [0, -1.2, 0.5]], [2, [0, -1.9, 0]]] });
        let goal = goal(2, [0.0, -2.0, 0.0], path, 2.0);
        let tracks = solve(&leg(), &[], std::slice::from_ref(&goal), 2.0).expect("solve");
        assert_eq!(tracks.len(), 2);
        assert!(worst(&leg(), &tracks, &goal, 2.0) < 5e-3);
        // Law of cosines for the half-way pose, 1.3 from the hip.
        let knee = PI - (1.0 - 1.3f64.powi(2) / 2.0).acos();
        let shin = tracks.iter().find(|t| t.target == 1).expect("shin");
        assert!((shin.sample(1.0, 2.0) - knee).abs() < 5e-3);
        assert_eq!(shin.keys[0][1], shin.keys.last().expect("keys")[1]);
    }

    #[test]
    fn planted_feet_stay_planted_while_the_body_moves() {
        let mut links = leg();
        let slide = LinkJoint {
            turns: false,
            at: DVec3::ZERO,
            axis: DVec3::Y,
            limits: None,
            position: 0.0,
        };
        links.push(link("body", None, Some(slide)));
        links[0].parent = Some(3);
        let bob = Track {
            target: 3,
            interpolation: Interpolation::Smooth,
            keys: vec![[0.0, -0.3], [0.5, -0.1], [1.0, -0.3]],
        };
        let path = json!({ "stride": { "step": [0, 0, 0.6], "lift": [0, 0.2, 0], "ground": 0.6 } });
        let goal = goal(2, [0.0, -2.0, 0.0], path, 1.0);
        let mut tracks = solve(
            &links,
            std::slice::from_ref(&bob),
            std::slice::from_ref(&goal),
            1.0,
        )
        .expect("solve");
        assert!(
            tracks.iter().all(|t| t.target != 3),
            "the body keeps its own track"
        );
        tracks.push(bob);
        assert!(worst(&links, &tracks, &goal, 1.0) < 5e-3);
        // On the ground the foot neither rises nor changes speed.
        for i in 0..=5 {
            let time = f64::from(i) * 0.1;
            let expected = DVec3::new(0.0, -2.0, 0.3 - time);
            assert!(goal.position(time, 1.0).abs_diff_eq(expected, 1e-6));
        }
        assert!(goal
            .position(0.8, 1.0)
            .abs_diff_eq(DVec3::new(0.0, -1.8, 0.0), 1e-6));
    }

    #[test]
    fn redundant_arms_aim_and_close_their_loop() {
        let mut links = vec![link("base", None, hinge([0.0; 3], DVec3::Y, None))];
        for i in 0..4 {
            let at = [0.0, 0.5 * f64::from(i), 0.1 * f64::from(i % 2)];
            links.push(link(
                "arm",
                Some(i as usize),
                hinge(at, DVec3::X, Some([-2.6, 2.6])),
            ));
        }
        let path = json!({
            "keys": [[0, [0.6, 0.3, 0.6]], [1, [-0.6, 0.3, 0.6]], [2, [-0.3, 0.6, 1]], [3, [0.6, 0.3, 0.6]]],
            "aim": { "axis": [0, 1, 0], "toward": [0, -1, 0] }
        });
        let goal = goal(4, [0.0, 2.0, 0.0], path, 3.0);
        let tracks = solve(&links, &[], std::slice::from_ref(&goal), 3.0).expect("solve");
        assert!(worst(&links, &tracks, &goal, 3.0) < 5e-3);
        for track in &tracks {
            assert_eq!(track.keys[0][1], track.keys.last().expect("keys")[1]);
        }
        // Turning about Y does not tilt, so the others must add up to half a turn.
        let tilt: f64 = tracks
            .iter()
            .filter(|t| t.target != 0)
            .map(|t| t.sample(1.3, 3.0))
            .sum();
        assert!((tilt.abs() - PI).abs() < 0.02, "{tilt}");
    }

    #[test]
    fn full_circles_do_not_snap_back() {
        let links = [link("crank", None, hinge([0.0; 3], DVec3::Z, None))];
        let keys: Vec<_> = (0..=400)
            .map(|i| f64::from(i) / 200.0)
            .map(|t| json!([t, [(t * TAU).cos(), (t * TAU).sin(), 0]]))
            .collect();
        let path = json!({ "keys": keys, "ease": "linear" });
        let goal = goal(0, [1.0, 0.0, 0.0], path, 2.0);
        let tracks = solve(&links, &[], &[goal], 2.0).expect("solve");
        let end = tracks[0].keys.last().expect("key")[1];
        assert!((end - 2.0 * TAU).abs() < 1e-2, "{end}");
    }

    #[test]
    fn shared_joints_serve_several_goals() {
        // A slide carries two arms; one goal alone needs it.
        let slide = LinkJoint {
            turns: false,
            at: DVec3::ZERO,
            axis: DVec3::X,
            limits: Some([-5.0, 5.0]),
            position: 0.0,
        };
        let links = [
            link("slide", None, Some(slide)),
            link("left", Some(0), hinge([0.0; 3], DVec3::Z, None)),
            link("right", Some(0), hinge([1.0, 0.0, 0.0], DVec3::Z, None)),
        ];
        let goals = [
            goal(1, [0.0, 1.0, 0.0], json!({ "keys": [[0, [2, 1, 0]]] }), 1.0),
            goal(2, [1.0, 1.0, 0.0], json!({ "keys": [[0, [4, 0, 0]]] }), 1.0),
        ];
        let tracks = solve(&links, &[], &goals, 1.0).expect("solve");
        for goal in &goals {
            assert!(worst(&links, &tracks, goal, 1.0) < 2e-3);
        }
    }

    #[test]
    fn failures_say_what_is_in_the_way() {
        let run = |to: [f64; 3]| {
            let goal = goal(2, [0.0, -2.0, 0.0], json!({ "keys": [[0, to]] }), 1.0);
            solve(&leg(), &[], &[goal], 1.0).expect_err("out of reach")
        };
        let far = run([0.0, -2.5, 0.0]);
        assert!(
            far.contains("within 0.5000 m") && far.contains("`foot`"),
            "{far}"
        );
        // Folded up as far as the knee allows, the foot is still 0.63 away.
        let near = run([0.0, 0.0, 0.0]);
        assert!(near.contains("limits: `shin` (143.2"), "{near}");

        let goal = goal(
            0,
            [0.0, -1.0, 0.0],
            json!({ "keys": [[0, [0, -1, 0]]] }),
            1.0,
        );
        let track = Track {
            target: 0,
            interpolation: Interpolation::Linear,
            keys: vec![[0.0, 0.0]],
        };
        let error = solve(&leg(), &[track], &[goal], 1.0).expect_err("no joint left");
        assert!(error.contains("nothing can move `thigh`"), "{error}");
    }

    #[test]
    fn jumps_are_refused() {
        // Straight through the axis of a turntable with a sliding arm that cannot
        // go negative: the table would have to turn half around in an instant.
        let slide = LinkJoint {
            turns: false,
            at: DVec3::ZERO,
            axis: DVec3::X,
            limits: Some([-1.0, 3.0]),
            position: 0.0,
        };
        let links = [
            link("table", None, hinge([0.0; 3], DVec3::Y, None)),
            link("arm", Some(0), Some(slide)),
        ];
        let path = json!({ "keys": [[0, [1, 0, 0]], [1, [-1, 0, 0]]], "ease": "linear" });
        let goal = goal(1, [1.0, 0.0, 0.0], path, 1.0);
        let error = solve(&links, &[], &[goal], 1.0).expect_err("jump");
        assert!(error.contains("jump at 0.5"), "{error}");
    }
}
