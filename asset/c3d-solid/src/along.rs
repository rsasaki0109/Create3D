//! Motion as a function of time.

use std::collections::BTreeMap;

use c3d_animation::Place;
use c3d_core::math::{DMat3, DQuat, EulerRot};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::{expr, tube, SolidError, Vec3};

/// Gives parameters their values at a moment of a clip.
pub(crate) struct Clock<'a> {
    /// Parameters of the recipe.
    pub(crate) known: &'a BTreeMap<String, f64>,
    /// Those of the clip, which may depend on the time.
    pub(crate) raw: &'a Map<String, Value>,
    pub(crate) duration: f64,
    pub(crate) path: String,
}

impl Clock<'_> {
    /// Every name has to mean one thing.
    pub(crate) fn check(&self) -> Result<(), SolidError> {
        for name in self.raw.keys() {
            if name == "t" || name == "i" || self.known.contains_key(name) {
                return Err(SolidError::new(
                    format!("{}.{name}", self.path),
                    "this name is taken, by the recipe, the time `t`, or the copy `i`",
                ));
            }
        }
        if self.known.contains_key("t") {
            return Err(SolidError::new(
                "parameters.t",
                "`t` is the time in animations with a `formula` or `move`; rename this parameter",
            ));
        }
        Ok(())
    }

    fn at(&self, time: f64, copy: Option<usize>) -> Moment<'_> {
        let mut known = self.known.clone();
        known.insert("t".into(), time);
        known.extend(copy.map(|i| ("i".into(), i as f64)));
        Moment {
            known,
            raw: self.raw,
            time,
        }
    }

    pub(crate) fn value(
        &self,
        formula: &Value,
        time: f64,
        copy: Option<usize>,
        path: &str,
    ) -> Result<f64, SolidError> {
        self.at(time, copy).number(formula, path)
    }
}

/// What formulas can use at some time.
struct Moment<'a> {
    known: BTreeMap<String, f64>,
    raw: &'a Map<String, Value>,
    time: f64,
}

impl Moment<'_> {
    fn number(&mut self, formula: &Value, path: &str) -> Result<f64, SolidError> {
        expr::formula(formula, &mut self.known, self.raw)
            .map_err(|message| SolidError::new(path, format!("at t = {:.3}: {message}", self.time)))
    }

    fn vector(&mut self, formulas: &[Value; 3], path: &str) -> Result<Vec3, SolidError> {
        let mut values = [0.0; 3];
        for (k, value) in values.iter_mut().enumerate() {
            *value = self.number(&formulas[k], &format!("{path}[{k}]"))?;
        }
        Ok(Vec3::from(values))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLed {
    point: Option<Value>,
    to: Option<[Value; 3]>,
    rotate: Option<[Value; 3]>,
    along: Option<Value>,
    distance: Option<Value>,
    ahead: Option<Value>,
}

/// How a part without a joint is led: to where formulas say, or along a line.
pub(crate) struct Led {
    /// The point of the part that is led, in model coordinates.
    pub(crate) point: Vec3,
    way: Way,
}

enum Way {
    To {
        to: [Value; 3],
        rotate: Option<[Value; 3]>,
    },
    Along {
        line: Line,
        distance: Option<Value>,
        /// Direction of the part that points along the line.
        ahead: Option<Vec3>,
    },
}

impl Led {
    pub(crate) fn new(
        raw: Value,
        clock: &Clock<'_>,
        copy: Option<usize>,
        path: &str,
    ) -> Result<Self, SolidError> {
        let fail = |message: &str| SolidError::new(path, message);
        let raw: RawLed = serde_json::from_value(raw).map_err(|err| fail(&err.to_string()))?;
        let mut known = clock.known.clone();
        known.extend(copy.map(|i| ("i".into(), i as f64)));
        let fixed = |value: Value, key: &str| -> Result<Value, SolidError> {
            let mut value = value;
            expr::substitute(&mut value, &known, &format!("{path}.{key}"))?;
            Ok(value)
        };
        let place = |value: Value, key: &str| -> Result<Vec3, SolidError> {
            let place: [f64; 3] = serde_json::from_value(fixed(value, key)?)
                .map_err(|_| SolidError::new(format!("{path}.{key}"), "expected [x, y, z]"))?;
            Ok(Vec3::from(place))
        };
        let point = raw.point.ok_or_else(|| {
            fail("needs `point`, the point of the part that is led, such as its center, in model coordinates")
        })?;
        let point = place(point, "point")?;
        let way = match (raw.to, raw.along) {
            (Some(to), None) => {
                if raw.distance.is_some() || raw.ahead.is_some() {
                    return Err(fail("`distance` and `ahead` go with `along`"));
                }
                Way::To {
                    to,
                    rotate: raw.rotate,
                }
            }
            (None, Some(along)) => {
                if raw.rotate.is_some() {
                    return Err(fail("`rotate` goes with `to`; use `ahead` with `along`"));
                }
                let key = format!("{path}.along");
                let points: Vec<[f64; 3]> = serde_json::from_value(fixed(along, "along")?)
                    .map_err(|_| SolidError::new(&key, "expected a list of points [x, y, z]"))?;
                let points: Vec<Vec3> = points.into_iter().map(Vec3::from).collect();
                if points.len() < 2 || points.windows(2).any(|w| w[0].distance(w[1]) < 1e-9) {
                    return Err(SolidError::new(
                        key,
                        "needs at least 2 points, each away from the one before",
                    ));
                }
                let ahead = raw.ahead.map(|value| place(value, "ahead")).transpose()?;
                let ahead = match ahead {
                    Some(way) if way.cross(Vec3::Y).length() <= way.length() * 0.02 => {
                        return Err(fail("`ahead` must not be zero or point up or down"))
                    }
                    ahead => ahead,
                };
                Way::Along {
                    line: Line::new(&points),
                    distance: raw.distance,
                    ahead,
                }
            }
            _ => {
                return Err(fail(
                    "needs either `to`, three formulas of the time `t` for where the point is, or \
                     `along`, a list of points to go through",
                ))
            }
        };
        Ok(Self { point, way })
    }

    /// Where the point is at a time, and how the part is turned about it.
    pub(crate) fn at(
        &self,
        time: f64,
        clock: &Clock<'_>,
        copy: Option<usize>,
        path: &str,
    ) -> Result<Place, SolidError> {
        let mut now = clock.at(time, copy);
        match &self.way {
            Way::To { to, rotate } => {
                let at = now.vector(to, &format!("{path}.to"))?;
                let turn = match rotate {
                    None => DQuat::IDENTITY,
                    Some(rotate) => {
                        let angles = now.vector(rotate, &format!("{path}.rotate"))?;
                        let [x, y, z] = angles.to_array().map(f64::to_radians);
                        DQuat::from_euler(EulerRot::ZYX, z, y, x)
                    }
                };
                Ok((at, turn))
            }
            Way::Along {
                line,
                distance,
                ahead,
            } => {
                let length = line.length();
                let path = format!("{path}.distance");
                let gone = match distance {
                    None => length * time / clock.duration,
                    Some(distance) => now.number(distance, &path)?,
                };
                let gone = if line.closed && distance.is_some() {
                    gone.rem_euclid(length)
                } else if (-1e-6 * length..=length * (1.0 + 1e-6)).contains(&gone) {
                    gone.clamp(0.0, length)
                } else {
                    return Err(SolidError::new(
                        path,
                        format!(
                            "is {gone:.5} m at t = {time:.3}, but the line is {length:.5} m long"
                        ),
                    ));
                };
                let (at, way) = line.at(gone);
                let turn = match ahead {
                    None => DQuat::IDENTITY,
                    Some(_) if way.cross(Vec3::Y).length() < 0.02 => {
                        return Err(SolidError::new(
                            path,
                            format!(
                                "the line goes straight up or down at {gone:.5} m, where `ahead` \
                                 cannot keep the part upright; use `to` with `rotate`"
                            ),
                        ))
                    }
                    Some(ahead) => DQuat::from_mat3(&(upright(way) * upright(*ahead).transpose())),
                };
                Ok((at, turn))
            }
        }
    }
}

/// Axes that point forward, up, and to the side.
fn upright(way: Vec3) -> DMat3 {
    let way = way.normalize();
    let side = way.cross(Vec3::Y).normalize();
    DMat3::from_cols(way, side.cross(way), side)
}

/// A smooth line with its length up to each of its points.
struct Line {
    points: Vec<(Vec3, f64)>,
    ways: Vec<Vec3>,
    closed: bool,
}

impl Line {
    fn new(points: &[Vec3]) -> Self {
        let line = tube::way(points);
        let closed = points.len() > 3 && points[0] == points[points.len() - 1];
        let mut length = 0.0;
        let mut before = line[0];
        let points: Vec<(Vec3, f64)> = line
            .into_iter()
            .map(|p| {
                length += p.distance(before);
                before = p;
                (p, length)
            })
            .collect();
        let count = points.len();
        let way = |i: usize| (points[i + 1].0 - points[i].0).normalize();
        let ways = (0..count)
            .map(|i| match i {
                0 if closed => way(count - 2) + way(0),
                0 => way(0),
                i if i == count - 1 && closed => way(count - 2) + way(0),
                i if i == count - 1 => way(i - 1),
                i => way(i - 1) + way(i),
            })
            .map(|way| way.normalize())
            .collect();
        Self {
            points,
            ways,
            closed,
        }
    }

    fn length(&self) -> f64 {
        self.points[self.points.len() - 1].1
    }

    fn at(&self, gone: f64) -> (Vec3, Vec3) {
        let next = self.points.partition_point(|(_, length)| *length <= gone);
        let next = next.clamp(1, self.points.len() - 1);
        let ((a, from), (b, to)) = (self.points[next - 1], self.points[next]);
        let share = ((gone - from) / (to - from)).clamp(0.0, 1.0);
        let way = self.ways[next - 1].lerp(self.ways[next], share);
        (a.lerp(b, share), way.normalize())
    }
}
