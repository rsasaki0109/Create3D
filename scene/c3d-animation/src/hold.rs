use c3d_core::EntityId;
use serde::{Deserialize, Serialize};

/// Shortest accepted grip, in seconds.
const SHORTEST: f64 = 1e-3;

/// Something moves with something else for a while, then stays where it was left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hold<T = EntityId> {
    /// What is held.
    pub target: T,
    /// What holds it.
    pub by: T,
    /// Start in seconds.
    pub from: f64,
    /// End in seconds.
    pub to: f64,
}

/// A [`Hold`] as an author writes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Held {
    /// Name of what holds it.
    pub by: String,
    /// Start in seconds.
    pub from: f64,
    /// End in seconds; the end of the clip by default.
    pub to: Option<f64>,
}

/// Check that holds fit the clip, do not overlap, and never go in circles.
///
/// `carrier` returns what an item is attached to for good.
pub fn check_holds<T: Clone + PartialEq>(
    holds: &[Hold<T>],
    duration: f64,
    name: impl Fn(&T) -> String,
    carrier: impl Fn(&T) -> Option<T>,
) -> Result<(), String> {
    for (index, hold) in holds.iter().enumerate() {
        let target = name(&hold.target);
        let Hold { from, to, .. } = *hold;
        if !(from >= 0.0 && to <= duration && to - from >= SHORTEST) {
            return Err(format!(
                "`{target}` is held from {from} to {to} s; both must lie within the clip, which \
                 lasts {duration} s, and the end after the start"
            ));
        }
        let overlaps = |other: &&Hold<T>| {
            other.target == hold.target && other.from < to - 1e-9 && from < other.to - 1e-9
        };
        if let Some(other) = holds[..index].iter().find(overlaps) {
            return Err(format!(
                "`{target}` is held twice at once: by `{}` from {} to {} s and by `{}` from \
                 {from} to {to} s",
                name(&other.by),
                other.from,
                other.to,
                name(&hold.by)
            ));
        }
        let mut seen: Vec<T> = Vec::new();
        let mut open = vec![hold.by.clone()];
        while let Some(item) = open.pop() {
            if item == hold.target {
                return Err(format!(
                    "`{}` cannot hold `{target}`, which carries or holds it itself",
                    name(&hold.by)
                ));
            }
            if seen.contains(&item) {
                continue;
            }
            open.extend(carrier(&item));
            open.extend(
                holds
                    .iter()
                    .filter(|h| h.target == item)
                    .map(|h| h.by.clone()),
            );
            seen.push(item);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(holds: &[(&str, &str, f64, f64)]) -> Result<(), String> {
        let holds: Vec<Hold<String>> = holds
            .iter()
            .map(|(target, by, from, to)| Hold {
                target: (*target).into(),
                by: (*by).into(),
                from: *from,
                to: *to,
            })
            .collect();
        // A lid is part of the box.
        let carrier = |item: &String| (item == "lid").then(|| "box".to_string());
        check_holds(&holds, 5.0, Clone::clone, carrier)
    }

    #[test]
    fn impossible_holds_are_explained() {
        assert_eq!(
            check(&[("cup", "a", 0.0, 2.0), ("cup", "b", 2.0, 5.0)]),
            Ok(())
        );
        let error = |holds: &[(&str, &str, f64, f64)]| check(holds).expect_err("must fail");
        assert!(error(&[("cup", "a", 2.0, 6.0)]).contains("lasts 5 s"));
        assert!(error(&[("cup", "a", 2.0, 2.0)]).contains("after the start"));
        assert!(error(&[("cup", "a", f64::NAN, 2.0)]).contains("within"));
        assert!(error(&[("cup", "a", 0.0, 2.0), ("cup", "b", 1.0, 3.0)]).contains("twice"));
        assert!(error(&[("cup", "cup", 0.0, 2.0)]).contains("cannot hold"));
        assert!(error(&[("box", "lid", 0.0, 2.0)]).contains("cannot hold"));
        assert!(error(&[("a", "b", 0.0, 1.0), ("b", "a", 2.0, 3.0)]).contains("itself"));
    }
}
