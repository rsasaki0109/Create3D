//! Places shapes on the surface of others.

use c3d_core::math::{DMat3, DQuat, Length};
use serde::Deserialize;
use serde_json::Value;

use crate::{Shape, SolidError, Vec3};

/// Steps along the line in which a surface is searched.
const STEPS: u32 = 2048;
/// Part of the line over which the way a surface faces is seen.
const SMALL: f64 = 1e-4;

/// Where a shape goes: where a line first meets the surface of another one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct On {
    shape: Value,
    from: [f64; 3],
    to: [f64; 3],
    #[serde(default)]
    up: Up,
}

/// Where +Y of what is placed points.
#[derive(Deserialize, Default, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Up {
    /// Straight away from the surface.
    #[default]
    Surface,
    /// Back along the line.
    Line,
}

/// Place and turn of a shape that is on the surface of another one, which `parse` reads.
pub(crate) fn place(
    value: Value,
    path: &str,
    parse: impl FnOnce(Value, &str) -> Result<Shape, SolidError>,
) -> Result<(Vec3, DQuat), SolidError> {
    let fail = |message: String| SolidError::new(path, message);
    let on: On = serde_json::from_value(value).map_err(|err| fail(err.to_string()))?;
    let (from, to) = (Vec3::from(on.from), Vec3::from(on.to));
    let shape = parse(on.shape, &format!("{path}.shape"))?;
    let place = first_met(&shape, from, to).map_err(fail)?;
    let back = (from - to).unit();
    let up = match on.up {
        Up::Line => back,
        Up::Surface => {
            let step = from.gap(to) * SMALL;
            let along =
                |d: Vec3| shape.distance(place + d * step) - shape.distance(place - d * step);
            Vec3::new(along(Vec3::X), along(Vec3::Y), along(Vec3::Z)).unit_or(back)
        }
    };
    Ok((place, upright(up)))
}

/// Where the line between two points first meets the surface of a shape.
pub(crate) fn first_met(shape: &Shape, from: Vec3, to: Vec3) -> Result<Vec3, String> {
    if from == to {
        return Err("`from` and `to` are equal".into());
    }
    let distance = |t: f64| shape.distance(from.lerp(to, t));
    if distance(0.0) <= 0.0 {
        return Err("`from` is inside of the shape; the line has to come from outside".into());
    }
    let Some((mut low, mut high)) = (1..=STEPS)
        .map(|i| f64::from(i) / f64::from(STEPS))
        .find(|t| distance(*t) <= 0.0)
        .map(|t| (t - 1.0 / f64::from(STEPS), t))
    else {
        let nearest = (0..=STEPS).map(|i| distance(f64::from(i) / f64::from(STEPS)));
        let nearest = nearest.fold(f64::INFINITY, f64::min);
        return Err(format!(
            "the line from `from` to `to` does not meet the shape: it stays {nearest:.6} m away"
        ));
    };
    for _ in 0..50 {
        let middle = (low + high) * 0.5;
        if distance(middle) > 0.0 {
            low = middle;
        } else {
            high = middle;
        }
    }
    Ok(from.lerp(to, high))
}

/// Turns +Y to `up`, and -Z as far up as that leaves: what is flat on the ground with its top
/// at -Z stands upright on a wall.
fn upright(up: Vec3) -> DQuat {
    let top = if up.y.abs() > 1.0 - 1e-6 {
        Vec3::NEG_Z
    } else {
        Vec3::Y
    };
    let z = (up * top.dot(up) - top).unit();
    DQuat::from_mat3(&DMat3::from_cols(up.cross(z), up, z))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shape(value: Value) -> Result<Shape, SolidError> {
        Shape::parse(value, "s", &|_| unreachable!())
    }

    #[test]
    fn shapes_stand_on_surfaces() {
        let ball = json!({ "op": "sphere", "radius": 1, "at": [1, 0, 0] });
        // Seen along Z at half the radius, the ball slopes by 30 degrees.
        let pin = |up: &str| {
            let on = json!({ "shape": ball, "from": [1.5, 0, 9], "to": [1.5, 0, 0], "up": up });
            shape(
                json!({ "op": "cylinder", "radius": 0.01, "height": 1, "at": [0, 0.5, 0],
                "on": on }),
            )
            .expect("shape")
        };
        let high = 0.75_f64.sqrt();
        let foot = Vec3::new(1.5, 0.0, high);
        for (up, out) in [("surface", Vec3::new(0.5, 0.0, high)), ("line", Vec3::Z)] {
            let pin = pin(up);
            for (height, expected) in [(0.0, 0.0), (1.0, 0.0), (0.5, -0.01), (1.25, 0.25)] {
                let off = pin.distance(foot + out * height) - expected;
                assert!(off.abs() < 1e-6, "{up} {height} {off}");
            }
        }
    }

    #[test]
    fn what_stands_on_walls_is_upright() {
        // Flat on the ground, the top is at -Z.
        for (up, right, top) in [
            (Vec3::Y, Vec3::X, Vec3::NEG_Z),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (Vec3::X, Vec3::NEG_Z, Vec3::Y),
            (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
        ] {
            let turn = upright(up);
            assert!((turn * Vec3::Y).gap(up) < 1e-12);
            assert!((turn * Vec3::X).gap(right) < 1e-12, "{up}");
            assert!((turn * Vec3::NEG_Z).gap(top) < 1e-12, "{up}");
        }
        assert!((upright(Vec3::NEG_Y) * Vec3::Y).gap(Vec3::NEG_Y) < 1e-12);
    }

    #[test]
    fn faults_are_explained() {
        let error = |from: [f64; 3], to: [f64; 3]| {
            let ball = json!({ "op": "sphere", "radius": 1 });
            shape(json!({ "op": "sphere", "radius": 0.1,
                "on": { "shape": ball, "from": from, "to": to } }))
            .expect_err("fault")
            .to_string()
        };
        let missed = error([1.5, 0.0, 9.0], [1.5, 0.0, -9.0]);
        assert!(
            missed.contains("s.on") && missed.contains("0.500000 m away"),
            "{missed}"
        );
        assert!(error([0.0; 3], [2.0, 0.0, 0.0]).contains("inside"));
        assert!(error([2.0; 3], [2.0; 3]).contains("equal"));
    }
}
