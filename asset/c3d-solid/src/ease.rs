//! Moves points that a curve passes through as little as it takes for the curve not to bend
//! too tightly.

use std::collections::HashMap;

use c3d_core::math::DVec2;

use crate::outline::{OutlinePoint, Spline};

/// Places looked at on each piece of the curve.
const SAMPLES: usize = 8;
const MOST_ROUNDS: usize = 80;
/// Share of the limit that is aimed for.
const AIM: f64 = 0.995;
/// Points on each side of a closed curve that are taken into account again.
const EXTRA: usize = 12;
/// How much less it matters where points go that were added, than the given ones.
const ADDED: f64 = 0.15;

/// Points of a curve, and which of them may move.
struct Run {
    /// Numbers of the points that it passes through.
    points: Vec<usize>,
    /// Coordinates that may change, as number of the point and axis, and how easily.
    free: Vec<(usize, usize, f64)>,
    level: (bool, bool),
    /// Pieces that count; the others repeat them.
    pieces: std::ops::Range<usize>,
}

impl Run {
    fn spline<'a>(&self, points: &'a [DVec2]) -> Spline<'a> {
        Spline::new(points, self.level.0, self.level.1)
    }

    fn points(&self, places: &[DVec2]) -> Vec<DVec2> {
        self.points.iter().map(|i| places[*i]).collect()
    }

    /// Put a point in the middle of each piece, so that the curve can be closer to the given
    /// ones. `added` gets the number of the point before each.
    fn refine(&mut self, places: &mut Vec<DVec2>, added: &mut Vec<usize>) {
        let points = self.points(places);
        let spline = self.spline(&points);
        let mut middles = HashMap::new();
        for i in self.pieces.clone() {
            middles.insert(self.points[i], places.len());
            self.free
                .extend([0, 1].map(|axis| (places.len(), axis, ADDED.sqrt().recip())));
            places.push(spline.at(i, 0.5));
            added.push(self.points[i]);
        }
        let last = self.points.len() - 1;
        let with_middle = |(i, point): (usize, &usize)| {
            let middle = (i < last).then(|| middles[point]);
            std::iter::once(*point).chain(middle)
        };
        self.points = (self.points.iter().enumerate())
            .flat_map(with_middle)
            .collect();
        self.pieces = self.pieces.start * 2..self.pieces.end * 2;
    }

    /// Distance of a place from the curve.
    fn distance(&self, places: &[DVec2], p: DVec2) -> f64 {
        let points = self.points(places);
        let spline = self.spline(&points);
        let pieces = self.pieces.clone();
        let line: Vec<DVec2> = pieces
            .flat_map(|i| (0..=32).map(move |k| (i, f64::from(k) / 32.0)))
            .map(|(i, t)| spline.at(i, t))
            .collect();
        let near = line.windows(2).map(|w| {
            let along = w[1] - w[0];
            let t = (p - w[0]).dot(along) / along.length_squared().max(1e-300);
            p.distance(w[0] + along * t.clamp(0.0, 1.0))
        });
        near.fold(f64::INFINITY, f64::min)
    }
}

/// Curvature at places all along the curve, and the piece each is on.
fn curvatures(run: &Run, places: &[DVec2]) -> Vec<(f64, DVec2)> {
    let points = run.points(places);
    let spline = run.spline(&points);
    let pieces = run.pieces.clone();
    let along = pieces.flat_map(|i| (0..=SAMPLES).map(move |k| (i, k as f64 / SAMPLES as f64)));
    along.map(|(i, t)| spline.bend(i, t)).collect()
}

/// The smallest step to where all `rows * step <= limits`, in turns over the rows (Hildreth).
/// `pulls` tells how much each row matters. Those of a similar problem are a good start.
fn nearest(rows: &[(Vec<f64>, f64)], count: usize, pulls: &mut [f64]) -> Vec<f64> {
    let mut step = vec![0.0; count];
    for ((row, _), pull) in rows.iter().zip(pulls.iter()) {
        for (s, v) in step.iter_mut().zip(row) {
            *s -= pull * v;
        }
    }
    let squares: Vec<f64> = (rows.iter())
        .map(|(row, _)| row.iter().map(|v| v * v).sum::<f64>().max(1e-300))
        .collect();
    for _ in 0..400 {
        let mut most = 0.0f64;
        for (((row, limit), pull), square) in rows.iter().zip(pulls.iter_mut()).zip(&squares) {
            let value: f64 = row.iter().zip(&step).map(|(a, b)| a * b).sum();
            let next = (*pull + (value - limit) / square).max(0.0);
            let change = next - *pull;
            *pull = next;
            for (s, v) in step.iter_mut().zip(row) {
                *s -= change * v;
            }
            most = most.max(change.abs() * square.sqrt());
        }
        if most < 1e-9 {
            break;
        }
    }
    step
}

/// The tightest bend of a curve, as a curvature and where.
fn tightest(run: &Run, places: &[DVec2]) -> (f64, DVec2) {
    let all = curvatures(run, places).into_iter();
    all.map(|(bend, at)| (bend.abs(), at))
        .fold((0.0, DVec2::ZERO), |a, b| if b.0 > a.0 { b } else { a })
}

/// Move the points of one curve so that no curvature is above `most`, if that is possible.
fn ease_run(run: &Run, places: &mut [DVec2], most: f64) {
    let given = places.to_vec();
    // No point moves farther at once than a part of the way to its neighbors.
    let neighbors = run.points.windows(2);
    let room = neighbors.map(|w| given[w[0]].distance(given[w[1]]));
    let reach = room.fold(f64::INFINITY, f64::min) * 0.1;
    let tiny = reach * 1e-5;
    let mut best: Option<(f64, Vec<DVec2>)> = None;
    let mut pulls = vec![0.0; curvatures(run, places).len()];
    for _ in 0..MOST_ROUNDS {
        let now = curvatures(run, places);
        let slopes: Vec<Vec<f64>> = (run.free.iter())
            .map(|(point, axis, _)| {
                let mut moved = places.to_vec();
                moved[*point][*axis] += tiny;
                let then = curvatures(run, &moved);
                let changes = then.iter().zip(&now).map(|(a, b)| (a.0 - b.0) / tiny);
                changes.collect()
            })
            .collect();
        // How far each coordinate is from where it was given.
        let off: Vec<f64> = (run.free.iter())
            .map(|(point, axis, ease)| (places[*point][*axis] - given[*point][*axis]) / ease)
            .collect();
        let mut rows = Vec::new();
        for (k, (bend, _)) in now.iter().enumerate() {
            let side = bend.signum();
            let row = slopes.iter().zip(&run.free);
            let row: Vec<f64> = row
                .map(|(slope, free)| slope[k] * free.2 * side / most)
                .collect();
            let here: f64 = row.iter().zip(&off).map(|(a, b)| a * b).sum();
            rows.push((row, AIM - bend.abs() / most + here));
        }
        let wanted = nearest(&rows, run.free.len(), &mut pulls);
        let change = wanted.iter().zip(&off).zip(&run.free);
        let mut change: Vec<f64> = change.map(|((a, b), free)| (a - b) * free.2).collect();
        let largest = change.iter().fold(0.0f64, |a, b| a.max(b.abs()));
        let share = (reach / largest.max(1e-300)).min(1.0);
        change.iter_mut().for_each(|v| *v *= share);
        for ((point, axis, _), by) in run.free.iter().zip(&change) {
            places[*point][*axis] += by;
        }
        if tightest(run, places).0 <= most {
            let moved = run
                .free
                .iter()
                .map(|(point, axis, ease)| (places[*point][*axis] - given[*point][*axis]) / ease);
            let sum: f64 = moved.map(|by| by * by).sum();
            if best.as_ref().is_none_or(|(least, _)| sum < *least) {
                best = Some((sum, places.to_vec()));
            }
            if largest < reach * 1e-3 {
                break;
            }
        }
    }
    if let Some((_, found)) = best {
        places.copy_from_slice(&found);
    }
}

/// Move points of curves so that none bends with a radius below `bend`. Tells which moved how
/// far.
pub(crate) fn ease(
    points: &mut Vec<(OutlinePoint, usize)>,
    revolved: bool,
    bend: f64,
) -> Result<Vec<(usize, f64)>, String> {
    if bend <= 0.0 || !bend.is_finite() {
        return Err(format!("`bend` must be greater than 0, got {bend}"));
    }
    let count = points.len();
    let on_axis = |i: usize| revolved && points[i].0.place().x == 0.0;
    let is_curve = |i: usize| points[i].0.is_curve();
    let ends = |i: &usize| !is_curve(*i) || on_axis(*i);
    let mut runs = Vec::new();
    match (0..count).find(ends) {
        None => {
            let around = (0..count + 2 * EXTRA + 1).map(|i| (i + count * EXTRA - EXTRA) % count);
            runs.push(Run {
                points: around.collect(),
                free: (0..count)
                    .flat_map(|i| [(i, 0, 1.0), (i, 1, 1.0)])
                    .collect(),
                level: (false, false),
                pieces: EXTRA..EXTRA + count,
            });
        }
        Some(first) => {
            let mut run = vec![first];
            for i in (first + 1..=first + count).map(|i| i % count) {
                run.push(i);
                if !ends(&i) {
                    continue;
                }
                let (start, end) = (run[0], i);
                let straight = run.len() == 2
                    && ((!is_curve(start) && !is_curve(end)) || (on_axis(start) && on_axis(end)));
                if !straight {
                    let inner = run[1..run.len() - 1].iter();
                    let mut free: Vec<_> =
                        inner.flat_map(|i| [(*i, 0, 1.0), (*i, 1, 1.0)]).collect();
                    // On the axis they stay there.
                    free.extend(
                        [start, end]
                            .into_iter()
                            .filter(|i| is_curve(*i))
                            .map(|i| (i, 1, 1.0)),
                    );
                    runs.push(Run {
                        pieces: 0..run.len() - 1,
                        level: (is_curve(start), is_curve(end)),
                        points: run,
                        free,
                    });
                }
                run = vec![i];
            }
        }
    }
    let given: Vec<DVec2> = points.iter().map(|(p, _)| p.place()).collect();
    let mut places = given.clone();
    // Number of the point before each one that was added.
    let mut added = Vec::new();
    let mut moved = Vec::new();
    for run in &mut runs {
        if tightest(run, &places).0 <= bend.recip() {
            continue;
        }
        run.refine(&mut places, &mut added);
        ease_run(run, &mut places, bend.recip());
        let (tightest, at) = tightest(run, &places);
        if tightest > bend.recip() * 1.001 {
            return Err(format!(
                "the curve cannot keep to a `bend` of {bend}: near [{:.5}, {:.5}] it still has a \
                 radius of {:.5}. Give a smaller `bend`, or other points there",
                at.x,
                at.y,
                tightest.recip()
            ));
        }
        let mut own: Vec<usize> = run.points.iter().copied().filter(|i| *i < count).collect();
        own.sort_unstable();
        own.dedup();
        let off = own.into_iter().filter(|i| places[*i] != given[*i]);
        moved.extend(off.map(|i| (points[i].1, run.distance(&places, given[i]))));
    }
    let mut eased = Vec::with_capacity(places.len());
    for (i, (point, index)) in points.iter().enumerate() {
        let point = if places[i] == given[i] {
            *point
        } else {
            OutlinePoint::curve(places[i])
        };
        eased.push((point, *index));
        let middle = added.iter().position(|before| *before == i);
        eased.extend(middle.map(|k| (OutlinePoint::curve(places[count + k]), *index)));
    }
    *points = eased;
    moved.sort_by_key(|(index, _)| *index);
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eased(given: &[[f64; 2]], corners: usize, bend: f64) -> Result<Vec<(usize, f64)>, String> {
        let point = |(i, [x, y]): (usize, &[f64; 2])| {
            let point = if i < corners {
                OutlinePoint::Corner([*x, *y])
            } else {
                OutlinePoint::curve(DVec2::new(*x, *y))
            };
            (point, i)
        };
        let mut points: Vec<_> = given.iter().enumerate().map(point).collect();
        let moved = ease(&mut points, false, bend)?;
        // It is enough, and not more than that.
        let mut again = points.clone();
        assert!(ease(&mut again, false, bend * 0.999)
            .expect("fits")
            .is_empty());
        Ok(moved)
    }

    #[test]
    fn wide_curves_stay() {
        let circle: Vec<[f64; 2]> = (0..8)
            .map(|i| DVec2::from_angle(f64::from(i) * std::f64::consts::FRAC_PI_4).to_array())
            .collect();
        assert_eq!(eased(&circle, 0, 0.9), Ok(Vec::new()));
        // A circle can only get larger, by more as the curve is only nearly round.
        let moved = eased(&circle, 0, 1.2).expect("fits");
        assert_eq!(moved.len(), 8);
        for (_, by) in moved {
            assert!((0.2..0.3).contains(&by), "{by}");
        }
    }

    #[test]
    fn tight_places_give_way() {
        // Three corners of a box, and a wave as its fourth side.
        let wave = [
            [0.0, 0.0],
            [0.0, 30.0],
            [-20.0, 30.0],
            [-20.0, 0.0],
            [3.0, 5.0],
            [0.0, 10.0],
            [3.0, 15.0],
            [0.0, 20.0],
            [3.0, 25.0],
        ];
        let mut given = wave.to_vec();
        given[4..].reverse();
        given[..4].rotate_left(1);
        // Now [0, 30], [-20, 30], [-20, 0], [0, 0], and the curve back up.
        given[4..].reverse();
        let free = eased(&given, 4, 1.0).expect("fits");
        assert!(free.is_empty(), "{free:?}");
        let moved = eased(&given, 4, 3.0).expect("fits");
        assert!(!moved.is_empty());
        assert!(
            moved.iter().all(|(i, by)| *i >= 4 && *by < 1.5),
            "{moved:?}"
        );
        assert!(eased(&given, 4, 1e4).is_err());
    }
}
