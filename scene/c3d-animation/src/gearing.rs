use crate::{Interpolation, Link, Track};

const SAMPLES_PER_SECOND: f64 = 30.0;
const MIN_SAMPLES: f64 = 24.0;
/// Accepted miss, as a share of the farthest that a joint of the gearing goes, and as an
/// absolute value in radians or meters.
const SHARE: f64 = 1e-6;
const SLACK: f64 = 2e-5;
/// What counts as 0 among factors that are about 1.
const ZERO: f64 = 1e-9;

/// Joints that move in a fixed ratio, as through gears, belts, or screws.
#[derive(Debug, Clone, PartialEq)]
pub struct Gearing {
    /// The two links in contact, for messages.
    pub links: [usize; 2],
    /// Links and factors. The joint values, in radians or meters, times these add up to 0.
    pub terms: Vec<(usize, f64)>,
}

/// Add tracks for all joints that the ones with a track leave no choice.
///
/// With `hold`, joints that are left a choice stay at 0 until the others have none.
pub(crate) fn engage(
    gearings: &[Gearing],
    tracks: &mut Vec<Track<usize>>,
    duration: f64,
    hold: bool,
) {
    loop {
        let known = tracks.len();
        let mut open: Vec<usize> = Vec::new();
        for (link, _) in reached(gearings, tracks) {
            if !open.contains(&link) && tracks.iter().all(|t| t.target != link) {
                open.push(link);
            }
        }
        if open.is_empty() {
            return;
        }
        // One column per open joint, then one per known one, each about 1 in size.
        let columns: Vec<usize> = open
            .iter()
            .copied()
            .chain(tracks.iter().map(|t| t.target))
            .collect();
        let size: Vec<f64> = columns
            .iter()
            .map(|link| {
                let terms = gearings.iter().flat_map(|g| &g.terms);
                let factors = terms.filter(|(other, _)| other == link);
                let largest = factors.map(|(_, f)| f.abs()).fold(0.0, f64::max);
                if largest > 0.0 {
                    largest
                } else {
                    1.0
                }
            })
            .collect();
        let mut rows: Vec<Vec<f64>> = gearings
            .iter()
            .map(|gearing| {
                let sum = |link: &usize| -> f64 {
                    let terms = gearing.terms.iter().filter(|(other, _)| other == link);
                    terms.map(|(_, factor)| factor).sum()
                };
                columns.iter().zip(&size).map(|(l, s)| sum(l) / s).collect()
            })
            .collect();
        // Gauss-Jordan elimination of the open joints.
        let mut done = 0;
        for column in 0..open.len() {
            let Some(best) = (done..rows.len())
                .max_by(|a, b| rows[*a][column].abs().total_cmp(&rows[*b][column].abs()))
                .filter(|row| rows[*row][column].abs() > ZERO)
            else {
                continue;
            };
            rows.swap(done, best);
            let pivot = rows[done][column];
            rows[done].iter_mut().for_each(|v| *v /= pivot);
            let source = rows[done].clone();
            for (index, row) in rows.iter_mut().enumerate() {
                let factor = row[column];
                if index != done && factor != 0.0 {
                    row.iter_mut()
                        .zip(&source)
                        .for_each(|(v, s)| *v -= factor * s);
                }
            }
            done += 1;
        }
        let mut found = Vec::new();
        for row in &rows[..done] {
            let mut free = (0..open.len()).filter(|c| row[*c].abs() > ZERO);
            let (Some(column), None) = (free.next(), free.next()) else {
                continue;
            };
            let parts: Vec<(&Track<usize>, f64)> = tracks
                .iter()
                .enumerate()
                .map(|(k, track)| (track, k + open.len()))
                .filter(|(_, c)| row[*c].abs() > ZERO)
                .map(|(track, c)| (track, -row[c] * size[c] / (row[column] * size[column])))
                .collect();
            found.push(combined(open[column], &parts, duration));
        }
        tracks.extend(found);
        if tracks.len() == known {
            if !hold {
                return;
            }
            tracks.push(still(open[0]));
        }
    }
}

/// Terms of gearings that a track moves, directly or through others.
fn reached(gearings: &[Gearing], tracks: &[Track<usize>]) -> Vec<(usize, f64)> {
    let mut links: Vec<usize> = tracks.iter().map(|t| t.target).collect();
    let mut waiting: Vec<&Gearing> = gearings.iter().collect();
    let mut terms = Vec::new();
    while let Some(index) = waiting
        .iter()
        .position(|g| g.terms.iter().any(|(link, _)| links.contains(link)))
    {
        let gearing = waiting.swap_remove(index);
        links.extend(gearing.terms.iter().map(|(link, _)| *link));
        terms.extend(&gearing.terms);
    }
    terms
}

fn still(target: usize) -> Track<usize> {
    Track {
        target,
        interpolation: Interpolation::Linear,
        keys: vec![[0.0, 0.0]],
    }
}

/// Weighted sum of tracks.
fn combined(target: usize, parts: &[(&Track<usize>, f64)], duration: f64) -> Track<usize> {
    let Some(&(first, factor)) = parts.first() else {
        return still(target);
    };
    if parts.len() == 1 {
        // Exact with every way to move between keys.
        return Track {
            target,
            interpolation: first.interpolation,
            keys: first.keys.iter().map(|[t, v]| [*t, v * factor]).collect(),
        };
    }
    let alike = |way: Interpolation| parts.iter().all(|(t, _)| t.interpolation == way);
    let exact = alike(Interpolation::Linear) || alike(Interpolation::Step);
    let times = times(parts.iter().map(|(track, _)| *track), duration, !exact);
    Track {
        target,
        interpolation: if exact {
            first.interpolation
        } else {
            Interpolation::Linear
        },
        keys: times
            .into_iter()
            .map(|time| {
                let values = parts.iter().map(|(t, f)| t.sample(time, duration) * f);
                [time, values.sum()]
            })
            .collect(),
    }
}

/// Times of all keys, and evenly spread ones if wanted.
fn times<'a>(
    tracks: impl Iterator<Item = &'a Track<usize>>,
    duration: f64,
    spread: bool,
) -> Vec<f64> {
    let count = (duration * SAMPLES_PER_SECOND).ceil().max(MIN_SAMPLES);
    let even = (0..=count as usize).filter(|_| spread);
    let mut times: Vec<f64> = tracks
        .flat_map(|track| track.keys.iter().map(|k| k[0]))
        .chain(even.map(|i| duration * (i as f64 / count)))
        .collect();
    times.sort_by(f64::total_cmp);
    times.dedup_by(|b, a| *b - *a < 1e-6);
    times
}

/// How far a gearing is off at a time, and how much of that is accepted.
///
/// Joints without a track are at 0.
pub(crate) fn off(
    gearing: &Gearing,
    tracks: &[Track<usize>],
    time: f64,
    duration: f64,
) -> (f64, f64) {
    let mut sum = 0.0;
    let mut farthest = 0.0_f64;
    let mut largest = 0.0_f64;
    for (link, factor) in &gearing.terms {
        largest = largest.max(factor.abs());
        if let Some(track) = tracks.iter().find(|t| t.target == *link) {
            let value = track.sample(time, duration) * factor;
            sum += value;
            farthest = farthest.max(value.abs());
        }
    }
    // Sampled curves are a little off between their samples.
    (sum, farthest * SHARE + largest * SLACK)
}

/// Make sure that all gears really stay in step.
pub(crate) fn check(
    links: &[Link],
    gearings: &[Gearing],
    tracks: &[Track<usize>],
    duration: f64,
) -> Result<(), String> {
    for gearing in gearings {
        let moving = |link: usize| tracks.iter().find(|t| t.target == link);
        let involved: Vec<_> = gearing.terms.iter().filter_map(|t| moving(t.0)).collect();
        let times = times(involved.iter().copied(), duration, true);
        let bad = times.into_iter().find(|time| {
            let (off, accepted) = off(gearing, tracks, *time, duration);
            off.abs() > accepted
        });
        let Some(time) = bad else {
            continue;
        };
        let name = |link: usize| &links[link].name;
        let [a, b] = gearing.links.map(name);
        let unknown = gearing.terms.iter().filter(|t| moving(t.0).is_none());
        return Err(if unknown.count() > 1 {
            let mut open: Vec<String> = Vec::new();
            for (link, _) in reached(gearings, tracks) {
                let name = format!("`{}`", name(link));
                if moving(link).is_none() && !open.contains(&name) {
                    open.push(name);
                }
            }
            format!(
                "`{a}` and `{b}` are geared, but nothing decides how {} should move. Give one \
                 more of them a track, or hold it still with `\"keys\": [[0, 0]]`, usually the \
                 ring or the carrier of planetary gears",
                open.join(", ")
            )
        } else {
            let tracked: Vec<String> = involved
                .iter()
                .map(|track| format!("`{}`", name(track.target)))
                .collect();
            format!(
                "`{a}` and `{b}` are geared, but would slip at {time:.3} s: {} cannot move like \
                 that together with what else holds them. Give a track to only one joint of a \
                 gear train; the others follow",
                tracked.join(" and ")
            )
        });
    }
    for track in tracks {
        let limits = links[track.target].joint.as_ref().and_then(|j| j.limits);
        let geared = gearings
            .iter()
            .any(|g| g.terms.iter().any(|(link, _)| *link == track.target));
        let Some(([low, high], true)) = limits.map(|limits| (limits, geared)) else {
            continue;
        };
        let slack = 1e-6 * (high - low);
        let beyond = |key: &&[f64; 2]| key[1] < low - slack || key[1] > high + slack;
        if let Some([time, value]) = track.keys.iter().find(beyond) {
            let turns = links[track.target].joint.as_ref().is_some_and(|j| j.turns);
            let unit = if turns { 1f64.to_radians() } else { 1.0 };
            return Err(format!(
                "gears would take `{}` to {:.4} at {time:.3} s, beyond its limits {:.4} to {:.4}",
                links[track.target].name,
                value / unit,
                low / unit,
                high / unit
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use c3d_core::math::DVec3;

    use super::*;
    use crate::{drive, solve, LinkJoint, Pin};

    fn wheel(name: &str, parent: Option<usize>, at: [f64; 3]) -> Link {
        Link {
            name: name.into(),
            parent,
            joint: Some(LinkJoint {
                turns: true,
                at: at.into(),
                axis: DVec3::Z,
                limits: None,
                position: 0.0,
            }),
        }
    }

    fn geared(a: usize, b: usize, terms: &[(usize, f64)]) -> Gearing {
        Gearing {
            links: [a, b],
            terms: terms.to_vec(),
        }
    }

    fn track(target: usize, interpolation: Interpolation, keys: &[[f64; 2]]) -> Track<usize> {
        Track {
            target,
            interpolation,
            keys: keys.to_vec(),
        }
    }

    #[test]
    fn trains_follow_exactly_with_the_same_keys() {
        let links = ["a", "b", "c"].map(|name| wheel(name, None, [0.0; 3]));
        let gearings = [
            geared(1, 2, &[(1, 10.0), (2, 40.0)]),
            geared(0, 1, &[(0, 12.0), (1, 36.0)]),
        ];
        let keys = [[0.0, 0.5], [1.0, 60.0], [2.0, 0.5]];
        let given = [track(0, Interpolation::Smooth, &keys)];
        let found = solve(&links, &given, &[], &[], &gearings, 2.0).expect("solve");
        assert_eq!(found.len(), 2);
        let last = found.iter().find(|t| t.target == 2).expect("last wheel");
        assert_eq!(last.interpolation, Interpolation::Smooth);
        assert_eq!(last.keys.len(), 3);
        assert!((last.keys[1][1] - 60.0 / 12.0).abs() < 1e-12);
    }

    /// Sun, planet carrier, planet on it, and ring, with 12, 18 and 48 teeth.
    fn planetary() -> (Vec<Link>, Vec<Gearing>) {
        let links = vec![
            wheel("sun", None, [0.0; 3]),
            wheel("carrier", None, [0.0; 3]),
            wheel("planet", Some(1), [15.0, 0.0, 0.0]),
            wheel("ring", None, [0.0; 3]),
        ];
        let gearings = vec![
            geared(2, 0, &[(2, 18.0), (0, 12.0), (1, -12.0)]),
            geared(2, 3, &[(2, 18.0), (3, -48.0), (1, 48.0)]),
        ];
        (links, gearings)
    }

    #[test]
    fn planetary_gears_need_two_of_three() {
        let (links, gearings) = planetary();
        let linear = |link, to| track(link, Interpolation::Linear, &[[0.0, 0.0], [2.0, to]]);
        let open = solve(&links, &[linear(0, 5.0)], &[], &[], &gearings, 2.0);
        let error = open.expect_err("two left");
        assert!(
            error.contains("`ring`") && error.contains("[[0, 0]]"),
            "{error}"
        );

        let still = track(3, Interpolation::Linear, &[[0.0, 0.0]]);
        let found = solve(&links, &[linear(0, 5.0), still], &[], &[], &gearings, 2.0);
        let found = found.expect("solve");
        let end = |link: usize| {
            let track = found.iter().find(|t| t.target == link).expect("track");
            track.sample(2.0, 2.0)
        };
        assert!((end(1) - 5.0 * 12.0 / 60.0).abs() < 1e-9);

        // Alone, a joint takes along what it can while another one rests.
        let poses = drive(&links, &[], &gearings, 0, &[0.0, 0.1, 0.2]);
        assert_eq!(poses.len(), 3);
        assert_eq!(poses[2][0], (0, 0.2));
        for gearing in &gearings {
            let value = |link: usize| poses[2].iter().find(|p| p.0 == link).map_or(0.0, |p| p.1);
            let sum: f64 = gearing.terms.iter().map(|(l, f)| value(*l) * f).sum();
            assert!(sum.abs() < 1e-9);
        }
    }

    #[test]
    fn conflicts_and_limits_are_explained() {
        let mut links = vec![wheel("a", None, [0.0; 3]), wheel("b", None, [0.0; 3])];
        let gearings = [geared(1, 0, &[(0, 1.0), (1, 2.0)])];
        let linear = |link, to| track(link, Interpolation::Linear, &[[0.0, 0.0], [1.0, to]]);
        let both = [linear(0, 2.0), linear(1, 1.0)];
        let error = solve(&links, &both, &[], &[], &gearings, 1.0).expect_err("slips");
        assert!(error.contains("slip") && error.contains("`a`"), "{error}");
        let right = [linear(0, 2.0), linear(1, -1.0)];
        assert_eq!(
            solve(&links, &right, &[], &[], &gearings, 1.0),
            Ok(Vec::new())
        );

        links[1].joint.as_mut().expect("joint").limits = Some([-0.5, 0.5]);
        let error = solve(&links, &[linear(0, 2.0)], &[], &[], &gearings, 1.0);
        assert!(error.expect_err("too far").contains("limits"));
        assert_eq!(
            drive(&links, &[], &gearings, 0, &[0.0, 0.6, 1.0, 1.4]).len(),
            3
        );
    }

    #[test]
    fn gears_and_linkages_drive_each_other() {
        // A piston drives a crank, that a gear, and that another crank with its piston.
        let slider = |name: &str| {
            let mut link = wheel(name, None, [0.0; 3]);
            let joint = link.joint.as_mut().expect("joint");
            (joint.turns, joint.axis) = (false, DVec3::Y);
            link
        };
        let links = vec![
            wheel("crank", None, [0.0; 3]),
            wheel("rod", Some(0), [1.0, 0.0, 0.0]),
            slider("piston"),
            wheel("crank_2", None, [9.0, 0.0, 0.0]),
            wheel("rod_2", Some(3), [10.0, 0.0, 0.0]),
            slider("piston_2"),
        ];
        let pin = |rod: usize, x: f64| Pin {
            links: [rod, rod + 1],
            at: DVec3::new(x, 3.0, 0.0),
            slide: None,
        };
        let pins = [pin(1, 0.0), pin(4, 9.0)];
        let gearings = [geared(3, 0, &[(0, 1.0), (3, 1.0)])];
        let push = [track(
            2,
            Interpolation::Smooth,
            &[[0.0, 0.0], [1.0, 0.5], [2.0, 0.0]],
        )];
        let found = solve(&links, &push, &[], &pins, &gearings, 2.0).expect("solve");
        let mut targets: Vec<usize> = found.iter().map(|t| t.target).collect();
        targets.sort_unstable();
        assert_eq!(targets, [0, 1, 3, 4, 5]);
        let at = |link: usize| {
            let track = found.iter().find(|t| t.target == link).expect("track");
            track.sample(1.0, 2.0)
        };
        assert!((at(0) + at(3)).abs() < 1e-9);
        // The second one turns the other way, so its piston goes down.
        assert!(at(5) < -0.3, "{}", at(5));
        let poses = drive(&links, &pins, &gearings, 0, &[0.0, 0.1, 0.2]);
        assert_eq!(poses.len(), 3);
        assert_eq!(poses[2].len(), 6);
    }
}
