//! Cross-sections given by a few heights and widths.

use c3d_core::math::DVec2;

/// Points that an oval is drawn through.
const POINTS: usize = 48;
/// How square an oval may be: 2 is an ellipse.
const SQUARE: (f64, f64) = (1.5, 8.0);
/// How square one is if that does not follow from its places.
const PLAIN: f64 = 2.3;

/// An outline symmetric about x = 0 that is widest at the height `widest`.
struct Oval {
    half: f64,
    widest: f64,
    top: f64,
    bottom: f64,
    square: f64,
}

/// What is left of 1 at a share of the way along the other axis.
fn rest(share: f64, square: f64) -> f64 {
    (1.0 - share.abs().powf(square)).max(0.0).powf(1.0 / square)
}

impl Oval {
    /// Through the top at x = 0, one or two places beside it, and the bottom if given.
    fn new(through: &[[f64; 2]], widest: Option<f64>) -> Result<Self, String> {
        if through
            .iter()
            .flatten()
            .chain(&widest)
            .any(|v| !v.is_finite())
        {
            return Err("`through` needs numbers".into());
        }
        let (middle, mut beside): (Vec<[f64; 2]>, Vec<[f64; 2]>) =
            through.iter().partition(|p| p[0] == 0.0);
        let heights = || middle.iter().map(|p| p[1]);
        let top = heights().fold(f64::NEG_INFINITY, f64::max);
        let bottom = (middle.len() == 2).then(|| heights().fold(f64::INFINITY, f64::min));
        if !(1..=2).contains(&middle.len())
            || !(1..=2).contains(&beside.len())
            || beside.iter().any(|p| p[0] < 0.0 || p[1] >= top)
        {
            return Err(
                "`through` takes the top [0, y], one or two places [x, y] lower than that with x \
                 above 0, as the other side is the same, and the bottom [0, y] if it is not as far \
                 down as the top is up"
                    .into(),
            );
        }
        beside.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let [side_x, side_y] = beside[beside.len() - 1];
        let widest = widest.unwrap_or(match bottom {
            Some(bottom) => side_y.max((top + bottom) * 0.5),
            None => side_y,
        });
        let bottom = bottom.unwrap_or(widest * 2.0 - top);
        if widest >= top || bottom >= widest {
            return Err("the `widest` place must be between the top and the bottom".into());
        }
        let up = |y: f64| {
            (y - widest)
                / if y > widest {
                    top - widest
                } else {
                    widest - bottom
                }
        };
        if up(side_y) <= -1.0 {
            return Err(format!(
                "[{side_x}, {side_y}] is below the bottom, at {bottom}"
            ));
        }
        let half = |square: f64| side_x / rest(up(side_y), square);
        let found = |square: f64| Self {
            half: half(square),
            widest,
            top,
            bottom,
            square,
        };
        let [inner_x, inner_y] = match beside[..] {
            [inner, _] => inner,
            _ => return Ok(found(PLAIN)),
        };
        // The squarer, the higher it is there.
        let height = |square: f64| {
            let y = rest(inner_x / half(square), square);
            widest + y * (top - widest)
        };
        let (mut low, mut high) = SQUARE;
        let (least, most) = (height(low), height(high));
        if !(least..=most).contains(&inner_y) {
            return Err(format!(
                "no smooth oval passes [{inner_x}, {inner_y}] and [{side_x}, {side_y}]: at x = \
                 {inner_x} it can be from {least:.5} to {most:.5} high. Change one of them or \
                 `widest`, now {widest:.5}"
            ));
        }
        for _ in 0..60 {
            let middle = (low + high) * 0.5;
            if height(middle) < inner_y {
                low = middle;
            } else {
                high = middle;
            }
        }
        Ok(found(low))
    }

    fn at(&self, turn: f64) -> DVec2 {
        let way = DVec2::from_angle(turn * std::f64::consts::TAU);
        let far = way.x.abs().powf(self.square) + way.y.abs().powf(self.square);
        let p = way * far.powf(-1.0 / self.square);
        let high = if p.y > 0.0 {
            self.top - self.widest
        } else {
            self.widest - self.bottom
        };
        DVec2::new(p.x * self.half, self.widest + p.y * high)
    }
}

/// Points of the outline, counterclockwise from its right side.
pub(crate) fn oval(through: &[[f64; 2]], widest: Option<f64>) -> Result<Vec<DVec2>, String> {
    let oval = Oval::new(through, widest)?;
    Ok((0..POINTS)
        .map(|i| oval.at(i as f64 / POINTS as f64))
        .collect())
}

/// How high up an oval without a bottom should be widest at most: at its outer place, and as
/// far below the top as 0.6 of its half width, or it has sharp sides.
pub(crate) fn widest_at_most(through: &[[f64; 2]]) -> Option<f64> {
    let middle = || through.iter().filter(|p| p[0] == 0.0);
    let top = middle().next().filter(|_| middle().count() == 1)?[1];
    let [x, y] = *through.iter().max_by(|a, b| a[0].total_cmp(&b[0]))?;
    Some(y.min(top - x * 0.6))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The largest x at a height above the widest place.
    fn half_at(points: &[DVec2], y: f64) -> f64 {
        let pair = points.windows(2).find(|w| w[0].y <= y && y <= w[1].y);
        let w = pair.expect("a place at that height");
        w[0].lerp(w[1], (y - w[0].y) / (w[1].y - w[0].y)).x
    }

    #[test]
    fn ovals_pass_the_given_places() {
        let given = [[0.0, 36.0], [18.0, 33.0], [30.0, 12.0]];
        for widest in [None, Some(7.0), Some(10.0)] {
            let points = oval(&given, widest).unwrap();
            assert!(
                (points[POINTS / 4].y - 36.0).abs() < 1e-9 && points[POINTS / 4].x.abs() < 1e-9
            );
            // Straight lines between its points are a little inside.
            for [x, y] in [given[1], given[2]] {
                let off = x - half_at(&points[..=POINTS / 4], y);
                assert!((-1e-6..0.6).contains(&off), "{widest:?} {x}: {off}");
            }
            for p in &points {
                assert!(points
                    .iter()
                    .any(|q| (*q - DVec2::new(-p.x, p.y)).length() < 1e-9));
            }
        }
        let low = oval(&[[0.0, 2.0], [3.0, 0.5], [0.0, -1.0]], Some(0.5)).unwrap();
        assert!((low[0] - DVec2::new(3.0, 0.5)).length() < 1e-9);
        assert!((low[POINTS * 3 / 4].y + 1.0).abs() < 1e-9);
    }

    #[test]
    fn places_no_oval_passes_are_told() {
        let fault = |given: &[[f64; 2]]| oval(given, None).expect_err("a fault");
        assert!(fault(&[[0.0, 3.0]]).contains("one or two places"));
        assert!(fault(&[[1.0, 3.0], [2.0, 1.0]]).contains("the top"));
        assert!(fault(&[[0.0, 3.0], [1.8, 1.1], [2.0, 1.0]]).contains("can be from"));
    }
}
