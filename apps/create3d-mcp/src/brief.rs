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
