//! Lines of text as outlines, from the letters that come with this crate, see `fonts`.

use std::sync::OnceLock;

use c3d_core::math::DVec2;

use crate::polygon::Polygon;

static REGULAR: &[u8] = include_bytes!("../fonts/regular.bin");
static BOLD: &[u8] = include_bytes!("../fonts/bold.bin");

/// Largest turn from one side to the next along a curve, in radians.
const TURN: f64 = 0.06;
/// From one line to the next, in heights of capitals.
const LINE: f64 = 1.7;
/// Upright strokes, in heights of capitals.
const STROKES: [f64; 2] = [0.125, 0.205];

/// One letter: outlines around it and around the holes in it.
#[derive(Debug, Clone)]
pub(crate) struct Letter {
    pub outlines: Vec<Polygon>,
    low: DVec2,
    high: DVec2,
}

impl Letter {
    fn new(outlines: Vec<Polygon>) -> Self {
        let points = || outlines.iter().flat_map(|o| o.points());
        let low = points().fold(DVec2::INFINITY, |a, b| a.min(*b));
        let high = points().fold(DVec2::NEG_INFINITY, |a, b| a.max(*b));
        Self {
            outlines,
            low,
            high,
        }
    }

    fn distance(&self, p: DVec2) -> f64 {
        let (mut least, mut inside) = (f64::INFINITY, false);
        for outline in &self.outlines {
            let distance = outline.distance(p, false);
            least = least.min(distance.abs());
            inside ^= distance < 0.0;
        }
        if inside {
            -least
        } else {
            least
        }
    }
}

/// Text as flat letters that do not touch each other.
#[derive(Debug, Clone)]
pub(crate) struct Letters {
    /// What is written, empty for other outlines.
    pub text: String,
    pub letters: Vec<Letter>,
    stroke: f64,
}

#[derive(serde::Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Align {
    Left,
    #[default]
    Center,
    Right,
}

impl Letters {
    /// Capitals are `size` high and stand on y = 0. The error says what is wrong.
    pub(crate) fn new(
        text: &str,
        size: f64,
        bold: bool,
        align: Align,
        spacing: f64,
    ) -> Result<Self, String> {
        let font = font(bold);
        let scale = size / font.capitals;
        let mut letters = Vec::new();
        let mut unknown = String::new();
        for (row, line) in text.lines().enumerate() {
            let base = -(row as f64) * LINE * size;
            let mut x = 0.0;
            let mut before = None;
            let first = letters.len();
            for c in line.chars() {
                let Ok(index) = font.glyphs.binary_search_by_key(&c, |glyph| glyph.code) else {
                    if !unknown.contains(c) {
                        unknown.push(c);
                    }
                    continue;
                };
                x += before.map_or(0.0, |before| font.closer(before, index) * scale + spacing);
                before = Some(index);
                let glyph = &font.glyphs[index];
                if !glyph.outlines.is_empty() {
                    let place = |p: &DVec2| *p * scale + DVec2::new(x, base);
                    let outline = |points: &Vec<DVec2>| points.iter().map(place).collect();
                    letters.push(glyph.outlines.iter().map(outline).collect::<Vec<Vec<_>>>());
                }
                x += glyph.advance * scale;
            }
            // What is seen counts, not the space that belongs to the letters.
            let xs = || letters[first..].iter().flatten().flatten().map(|p| p.x);
            let (low, high) = xs().fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), x| {
                (low.min(x), high.max(x))
            });
            let start = match align {
                Align::Left => low,
                Align::Center => (low + high) * 0.5,
                Align::Right => high,
            };
            for p in letters[first..].iter_mut().flatten().flatten() {
                p.x -= start;
            }
        }
        if !unknown.is_empty() {
            return Err(format!(
                "there are no letters for `{unknown}`: `text` has those of Latin, Greek, and \
                 Cyrillic, digits, and common signs. Draw others with `extrude`."
            ));
        }
        if letters.is_empty() {
            return Err("`text` has nothing to see in it".into());
        }
        let letter = |outlines: Vec<Vec<DVec2>>| {
            Letter::new(outlines.into_iter().map(Polygon::new).collect())
        };
        let letters: Vec<Letter> = letters.into_iter().map(letter).collect();
        for (a, b) in letters.iter().zip(letters.iter().skip(1)) {
            let over = a.high.min(b.high) - a.low.max(b.low);
            let corners = |a: &Letter| -> Vec<DVec2> {
                a.outlines
                    .iter()
                    .flat_map(|o| o.points())
                    .copied()
                    .collect()
            };
            if over.min_element() > 0.0
                && (corners(a).iter().any(|p| b.distance(*p) <= 0.0)
                    || corners(b).iter().any(|p| a.distance(*p) <= 0.0))
            {
                return Err("letters overlap: make `spacing` larger".into());
            }
        }
        let (text, stroke) = (text.to_owned(), STROKES[usize::from(bold)] * size);
        Ok(Self {
            text,
            letters,
            stroke,
        })
    }

    /// A circle with a radius of 1, of so many sides.
    pub(crate) fn circle(sides: u32) -> Self {
        let step = std::f64::consts::TAU / f64::from(sides);
        let points = (0..sides).map(|i| DVec2::from_angle(f64::from(i) * step));
        Self {
            text: String::new(),
            letters: vec![Letter::new(vec![Polygon::new(points.collect())])],
            stroke: 2.0,
        }
    }

    /// Smallest distance between two letters. None if there is only one.
    pub(crate) fn gap(&self) -> Option<f64> {
        let mut least: Option<f64> = None;
        for (i, a) in self.letters.iter().enumerate() {
            for b in &self.letters[i + 1..] {
                let apart = (a.low - b.high).max(b.low - a.high).max(DVec2::ZERO);
                if least.is_some_and(|least| apart.length() >= least) {
                    continue;
                }
                let to = |a: &Letter, b: &Letter| {
                    let points = a.outlines.iter().flat_map(|o| o.points());
                    points.fold(f64::INFINITY, |least, p| least.min(b.distance(*p)))
                };
                let gap = to(a, b).min(to(b, a));
                least = Some(least.map_or(gap, |least| least.min(gap)));
            }
        }
        least
    }

    pub(crate) fn distance(&self, p: DVec2) -> f64 {
        let mut best = f64::INFINITY;
        for letter in &self.letters {
            let apart = (letter.low - p).max(p - letter.high).max(DVec2::ZERO);
            if apart.length() < best {
                best = best.min(letter.distance(p));
            }
        }
        best
    }

    pub(crate) fn map(&self, change: impl Fn(DVec2) -> DVec2) -> Self {
        let letter =
            |letter: &Letter| Letter::new(letter.outlines.iter().map(|o| o.map(&change)).collect());
        Self {
            text: self.text.clone(),
            letters: self.letters.iter().map(letter).collect(),
            stroke: self.stroke,
        }
    }

    pub(crate) fn bounds(&self) -> (DVec2, DVec2) {
        let letters = self.letters.iter();
        letters.fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(low, high), l| {
            (low.min(l.low), high.max(l.high))
        })
    }

    pub(crate) fn area(&self) -> f64 {
        let outline = |outline: &Polygon| {
            let points = outline.points();
            let next = points.iter().cycle().skip(1);
            let twice = points.iter().zip(next).map(|(a, b)| a.perp_dot(*b));
            twice.sum::<f64>() * 0.5
        };
        // Holes go round the other way.
        let letter = |l: &Letter| l.outlines.iter().map(outline).sum::<f64>().abs();
        self.letters.iter().map(letter).sum()
    }

    /// About as wide as strokes are.
    pub(crate) fn stroke(&self) -> f64 {
        self.stroke
    }
}

struct Glyph {
    code: char,
    advance: f64,
    outlines: Vec<Vec<DVec2>>,
}

struct Font {
    /// Height of capitals.
    capitals: f64,
    /// In order of their codes.
    glyphs: Vec<Glyph>,
    /// Places of two letters, and how much farther apart they are than usual.
    pairs: Vec<((u16, u16), i16)>,
}

impl Font {
    fn closer(&self, a: usize, b: usize) -> f64 {
        let pair = (a as u16, b as u16);
        let found = self.pairs.binary_search_by_key(&pair, |(pair, _)| *pair);
        found.map_or(0.0, |i| f64::from(self.pairs[i].1))
    }
}

fn font(bold: bool) -> &'static Font {
    static FONTS: [OnceLock<Font>; 2] = [OnceLock::new(), OnceLock::new()];
    FONTS[usize::from(bold)].get_or_init(|| read(if bold { BOLD } else { REGULAR }))
}

/// The format is described in `fonts/extract.py`.
fn read(mut data: &[u8]) -> Font {
    fn take<const N: usize>(data: &mut &[u8]) -> [u8; N] {
        let (first, rest) = data.split_first_chunk().expect("the font is complete");
        *data = rest;
        *first
    }
    let data = &mut data;
    let capitals = f64::from(u16::from_le_bytes(take(data)));
    let count = u16::from_le_bytes(take(data));
    let glyphs = (0..count).map(|_| {
        let code = char::from_u32(u32::from_le_bytes(take(data))).expect("it is a letter");
        let advance = f64::from(u16::from_le_bytes(take(data)));
        let [outlines] = take(data);
        let outlines = (0..outlines).map(|_| {
            let points = u16::from_le_bytes(take(data));
            let points = (0..points).map(|_| {
                let [x, y] = [0, 1].map(|_| f64::from(i16::from_le_bytes(take(data))));
                let [kind] = take(data);
                (DVec2::new(x, y), kind == 1)
            });
            flatten(&points.collect::<Vec<_>>())
        });
        let outlines = outlines.collect();
        Glyph {
            code,
            advance,
            outlines,
        }
    });
    let glyphs = glyphs.collect();
    let count = u32::from_le_bytes(take(data));
    let pairs = (0..count).map(|_| {
        let [a, b] = [0, 1].map(|_| u16::from_le_bytes(take(data)));
        ((a, b), i16::from_le_bytes(take(data)))
    });
    let pairs = pairs.collect();
    Font {
        capitals,
        glyphs,
        pairs,
    }
}

/// Points along an outline whose marked points are controls of cubic curves.
fn flatten(points: &[(DVec2, bool)]) -> Vec<DVec2> {
    let at = |i: usize| points[i % points.len()];
    let mut out = Vec::new();
    for i in 0..points.len() {
        let (a, control) = at(i);
        if control {
            continue;
        }
        out.push(a);
        if !at(i + 1).1 {
            continue;
        }
        let [b, c, d] = [1, 2, 3].map(|k| at(i + k).0);
        let sides = [b - a, c - b, d - c];
        let turn = |a: DVec2, b: DVec2| {
            if a == DVec2::ZERO || b == DVec2::ZERO {
                0.0
            } else {
                a.angle_to(b).abs()
            }
        };
        let turns = turn(sides[0], sides[1]) + turn(sides[1], sides[2]);
        let steps = (turns / TURN).ceil().max(1.0) as usize;
        out.extend((1..steps).map(|k| {
            let t = k as f64 / steps as f64;
            let s = 1.0 - t;
            a * (s * s * s) + b * (3.0 * s * s * t) + c * (3.0 * s * t * t) + d * (t * t * t)
        }));
    }
    out.dedup_by(|a, b| a.distance(*b) < 0.5);
    if out.len() > 1 && out[0].distance(out[out.len() - 1]) < 0.5 {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitals_have_the_size_asked_for_and_lines_are_centered() {
        for bold in [false, true] {
            let letters = Letters::new("HEX\nI", 0.01, bold, Align::Center, 0.0).unwrap();
            let (low, high) = letters.bounds();
            assert!((high.y - 0.01).abs() < 1e-12 && (low.y + 0.017).abs() < 1e-12);
            assert!((low.x + high.x).abs() < 1e-12);
            let middle = letters.distance(DVec2::new(0.0, -0.012));
            assert!(
                (middle + letters.stroke() * 0.5).abs() < 2e-4,
                "the I: {middle}"
            );
        }
    }

    #[test]
    fn holes_in_letters_are_open() {
        let o = Letters::new("O", 1.0, false, Align::Center, 0.0).unwrap();
        assert!(o.distance(DVec2::new(0.0, 0.5)) > 0.2);
        let (low, _) = o.bounds();
        assert!(o.distance(DVec2::new(low.x + 0.05, 0.5)) < 0.0);
    }

    #[test]
    fn every_letter_is_sound() {
        for bold in [false, true] {
            for glyph in font(bold).glyphs.iter().filter(|g| !g.outlines.is_empty()) {
                let sign = glyph.code.to_string();
                Letters::new(&sign, 1.0, bold, Align::Left, 0.0).unwrap();
            }
        }
    }

    #[test]
    fn unknown_letters_are_named() {
        let error = Letters::new("A株B", 1.0, false, Align::Left, 0.0).unwrap_err();
        assert!(error.contains("`株`"), "{error}");
        assert!(Letters::new(" \n", 1.0, false, Align::Left, 0.0).is_err());
        assert!(Letters::new("AB", 1.0, false, Align::Left, -0.5).is_err());
    }
}
