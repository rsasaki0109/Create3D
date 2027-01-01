//! Short answers: every digit and every repetition is something the reader pays for.

use c3d_project::LineSolid;
use serde_json::{json, Value};

/// Shorten numbers to five significant digits, and further to `finest`, the smallest length that
/// matters, but not below three digits. In a list, as of coordinates, what is less is noise.
pub fn round(value: &mut Value, finest: f64) {
    match value {
        Value::Number(number) if number.is_f64() => {
            if let Some(number) = number.as_f64() {
                *value = json!(shorter(number, finest));
            }
        }
        Value::Array(items) => {
            for item in items {
                round(item, finest);
                if item.as_f64().is_some_and(|n| n.abs() < finest * 0.5) {
                    *item = json!(0);
                }
            }
        }
        // Areas and volumes are no lengths.
        Value::Object(map) => map.iter_mut().for_each(|(name, value)| {
            let plain = matches!(name.as_str(), "area" | "volume" | "liters");
            round(value, if plain { f64::MIN_POSITIVE } else { finest });
        }),
        _ => {}
    }
}

fn shorter(number: f64, finest: f64) -> f64 {
    if number == 0.0 || !number.is_finite() {
        return number;
    }
    let digits = (number.abs() / finest).log10().floor() + 1.0;
    let digits = digits.clamp(3.0, 5.0) as usize;
    format!("{number:.*e}", digits - 1)
        .parse()
        .unwrap_or(number)
}

/// The smallest length that matters in something of this size: its fifth digit.
pub fn finest(size: f64) -> f64 {
    if size > 0.0 && size.is_finite() {
        10f64.powf(size.log10().floor() - 4.0)
    } else {
        1e-7
    }
}

/// The same pieces over and over, such as the ridges of a thread, have to go on for this long.
const REPEATS: usize = 3;

/// The longest series of pieces that is looked for.
const SERIES: usize = 6;

/// The pieces of material on a line, without names for their numbers, as there are many of them.
/// What repeats in even steps, up to `tolerance`, is told once.
pub fn line(solid: &[LineSolid], tolerance: f64) -> Value {
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < solid.len() {
        let rest = &solid[start..];
        let found = (1..=SERIES.min(rest.len() / REPEATS))
            .map(|length| (length, count(rest, length, tolerance)))
            .filter(|(_, count)| *count >= REPEATS)
            .max_by_key(|(length, count)| (length * count, usize::MAX - length));
        if let Some((length, count)) = found {
            let step =
                (rest[(count - 1) * length].from_to[0] - rest[0].from_to[0]) / (count - 1) as f64;
            let first: Vec<_> = rest[..length].iter().map(piece).collect();
            pieces.push(json!({ "repeat": count, "step": step, "first": first }));
            start += length * count;
        } else {
            pieces.push(piece(&rest[0]));
            start += 1;
        }
    }
    pieces.into()
}

/// Lines that go through surfaces where they should, which need not be told one by one.
#[derive(Default)]
pub struct Met {
    count: usize,
    most_off: f64,
}

impl Met {
    /// Compare where a line of some length goes through surfaces first.
    pub fn is_met(
        &mut self,
        solid: &[LineSolid],
        expected: &[f64],
        length: f64,
        within: f64,
    ) -> bool {
        // Where it starts or ends inside is no surface.
        let inside = |at: &f64| *at > length * 1e-9 && *at < length * (1.0 - 1e-9);
        let found = solid.iter().flat_map(|piece| piece.from_to);
        let mut found: Vec<f64> = found.filter(inside).collect();
        found.sort_by(f64::total_cmp);
        let missing = found.len() < expected.len() || (expected.is_empty() && !found.is_empty());
        let off = expected.iter().zip(&found).map(|(a, b)| (a - b).abs());
        let off = off.fold(0.0, f64::max);
        let met = !missing && off <= within;
        if met {
            self.count += 1;
            self.most_off = self.most_off.max(off);
        }
        met
    }

    pub fn told(&self) -> Option<Value> {
        (self.count > 0).then(|| json!({ "count": self.count, "most_off": self.most_off }))
    }
}

/// Parts with the same measurements, such as the legs of a table, are told once, with the
/// center of each.
pub fn group(parts: &mut Vec<Value>) {
    let plain = ["name", "min", "max", "size", "triangles", "volume"];
    let alike = |a: &Value, b: &Value| {
        let is_plain = |part: &Value| {
            let keys = part.as_object().map(|part| part.keys());
            keys.is_some_and(|mut keys| keys.all(|key| plain.contains(&key.as_str())))
        };
        let near = |a: &Value, b: &Value| match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() <= 2e-3 * a.abs().max(b.abs()),
            _ => a == b,
        };
        let same = |key: &str| match (&a[key], &b[key]) {
            (Value::Array(a), Value::Array(b)) => a.iter().zip(b).all(|(a, b)| near(a, b)),
            (a, b) => near(a, b),
        };
        is_plain(a) && is_plain(b) && same("size") && same("volume")
    };
    let mut grouped: Vec<Value> = Vec::new();
    while !parts.is_empty() {
        let first = parts.remove(0);
        let (same, rest): (Vec<Value>, Vec<Value>) =
            parts.drain(..).partition(|part| alike(&first, part));
        *parts = rest;
        if same.len() < 2 {
            grouped.push(first);
            // Keep the order.
            parts.splice(0..0, same);
            continue;
        }
        let all: Vec<&Value> = std::iter::once(&first).chain(&same).collect();
        let center = |part: &Value| -> Vec<f64> {
            let at = |key: &str, k: usize| part[key][k].as_f64().unwrap_or_default();
            (0..3)
                .map(|k| (at("min", k) + at("max", k)) * 0.5)
                .collect()
        };
        let centers: Vec<_> = all.iter().map(|part| center(part)).collect();
        let names: Vec<_> = all.iter().map(|part| part["name"].clone()).collect();
        grouped.push(
            json!({ "names": names, "centers": centers, "size": first["size"],
            "volume": first["volume"] }),
        );
    }
    *parts = grouped;
}

/// How many times the first `length` pieces come in a row.
fn count(solid: &[LineSolid], length: usize, tolerance: f64) -> usize {
    let step = solid[length].from_to[0] - solid[0].from_to[0];
    let same = |(i, piece): (usize, &LineSolid)| {
        let first = &solid[i % length];
        let along = step * (i / length) as f64;
        piece.part == first.part
            && piece.colors == first.colors
            && (0..2)
                .all(|end| (piece.from_to[end] - first.from_to[end] - along).abs() <= tolerance)
    };
    solid
        .iter()
        .enumerate()
        .take_while(|piece| same(*piece))
        .count()
        / length
}

fn piece(solid: &LineSolid) -> Value {
    let [from, to] = solid.from_to;
    let mut piece = json!([solid.part, from, to, solid.length]);
    if let (Some(colors), Value::Array(piece)) = (&solid.colors, &mut piece) {
        piece.push(json!({ "colors": colors }));
    }
    piece
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(part: &str, from: f64, to: f64) -> LineSolid {
        LineSolid {
            part: part.into(),
            from_to: [from, to],
            length: to - from,
            colors: None,
        }
    }

    #[test]
    fn numbers_get_no_longer_than_they_are_good_for() {
        let mut value = json!({ "gap": 0.000_160_734, "at": [0.090_265_31, 0.000_000_3, -0.05],
            "volume": 0.000_020_058_4, "overlap": 0.0, "count": 1_234_567 });
        round(&mut value, finest(0.19));
        let expected = json!({ "gap": 0.000161, "at": [0.09027, 0, -0.05],
            "volume": 0.000020058, "overlap": 0.0, "count": 1_234_567 });
        assert_eq!(value, expected);
        // What is small itself keeps its digits.
        let mut tiny = json!([0.000_123_456]);
        round(&mut tiny, finest(0.0002));
        assert_eq!(tiny, json!([0.00012346]));
    }

    #[test]
    fn lines_that_are_as_expected_are_counted() {
        let wall = [solid("cup", 0.0, 1.0), solid("cup", 3.0, 4.0)];
        let mut met = Met::default();
        assert!(met.is_met(&wall, &[1.0, 3.01], 10.0, 0.02));
        assert!(met.is_met(&wall, &[1.005, 3.0, 4.0], 10.0, 0.02));
        assert!(!met.is_met(&wall, &[1.05], 10.0, 0.02));
        assert!(!met.is_met(&wall, &[1.0, 3.0, 4.0, 5.0], 10.0, 0.02));
        assert!(!met.is_met(&wall, &[], 10.0, 0.02));
        assert!(met.is_met(&[], &[], 10.0, 0.02));
        let told = met.told().expect("three lines");
        assert_eq!(told["count"], 3);
        assert!((told["most_off"].as_f64().expect("number") - 0.01).abs() < 1e-9);
        assert!(Met::default().told().is_none());
    }

    #[test]
    fn parts_of_the_same_size_are_told_together() {
        let part = |name: &str, x: f64, width: f64| {
            json!({ "name": name, "min": [x, 0, 0], "max": [x + width, 1, 1],
                "size": [width, 1, 1], "triangles": 12, "volume": width })
        };
        let mut odd = part("odd", 9.0, 1.0);
        odd["warnings"] = json!(["thin"]);
        let mut parts = vec![
            part("leg_0", 0.0, 1.0),
            part("top", 0.0, 8.0),
            part("leg_1", 2.0, 1.001),
            odd.clone(),
            part("leg_2", 4.0, 1.0),
        ];
        group(&mut parts);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["names"], json!(["leg_0", "leg_1", "leg_2"]));
        assert_eq!(parts[0]["centers"][2], json!([4.5, 0.5, 0.5]));
        assert_eq!(parts[1]["name"], "top");
        assert_eq!(parts[2], odd);
        let mut two = vec![part("a", 0.0, 1.0), part("b", 2.0, 1.0)];
        group(&mut two);
        assert_eq!(two.len(), 2);
    }

    #[test]
    fn ridges_on_a_line_are_told_once() {
        let mut pieces = vec![solid("head", 0.0, 1.0)];
        for i in 0..4 {
            let at = 2.0 + 4.0 * f64::from(i);
            pieces.push(solid("screw", at, at + 1.5));
            pieces.push(solid("nut", at + 2.0, at + 3.0 + 0.001 * f64::from(i % 2)));
        }
        pieces.push(solid("screw", 18.0, 19.0));
        let expected = json!([["head", 0.0, 1.0, 1.0],
            { "repeat": 4, "step": 4.0, "first": [["screw", 2.0, 3.5, 1.5], ["nut", 4.0, 5.0, 1.0]] },
            ["screw", 18.0, 19.0, 1.0]]);
        assert_eq!(line(&pieces, 0.01), expected);
        // Uneven ones are not.
        let uneven = line(&pieces, 0.0001);
        assert_eq!(uneven.as_array().map(Vec::len), Some(10));
        assert_eq!(line(&[], 0.01), json!([]));
    }
}
