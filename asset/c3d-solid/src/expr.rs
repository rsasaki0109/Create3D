//! Arithmetic for `"=width / 2 - wall"` strings inside recipes.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::SolidError;

const MAX_DEPTH: usize = 64;

/// Resolve parameters, which may refer to each other in any order.
pub fn resolve_parameters(
    raw: &serde_json::Map<String, Value>,
) -> Result<BTreeMap<String, f64>, SolidError> {
    let mut done = BTreeMap::new();
    for name in raw.keys() {
        resolve(name, raw, &mut done, &mut Vec::new())
            .map_err(|message| SolidError::new(format!("parameters.{name}"), message))?;
    }
    Ok(done)
}

fn resolve(
    name: &str,
    raw: &serde_json::Map<String, Value>,
    done: &mut BTreeMap<String, f64>,
    active: &mut Vec<String>,
) -> Result<f64, String> {
    if let Some(value) = done.get(name) {
        return Ok(*value);
    }
    if active.iter().any(|entry| entry == name) {
        return Err(format!(
            "circular reference: {} -> {name}",
            active.join(" -> ")
        ));
    }
    if active.len() >= MAX_DEPTH {
        return Err("parameters refer to each other too deeply".into());
    }
    let value = match raw.get(name) {
        None => {
            let mut known: Vec<_> = raw.keys().chain(done.keys()).map(String::as_str).collect();
            known.sort_unstable();
            known.dedup();
            return Err(format!(
                "unknown parameter `{name}`; defined: {}",
                known.join(", ")
            ));
        }
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            active.push(name.to_string());
            let value = evaluate(text.trim_start_matches('='), &mut |other| {
                resolve(other, raw, done, active)
            })?;
            active.pop();
            value
        }
        Some(_) => return Err("expected a number or an expression string".into()),
    };
    if !value.is_finite() {
        return Err("value is not finite".into());
    }
    done.insert(name.to_string(), value);
    Ok(value)
}

/// Value of a number or expression that may use what is `known` and `raw` parameters, which
/// become known as far as they are needed.
pub fn formula(
    value: &Value,
    known: &mut BTreeMap<String, f64>,
    raw: &serde_json::Map<String, Value>,
) -> Result<f64, String> {
    match value {
        Value::Number(number) => Ok(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) if text.starts_with('=') => evaluate(&text[1..], &mut |name| {
            let found = resolve(name, raw, known, &mut Vec::new());
            found.map_err(|message| {
                if raw.contains_key(name) {
                    format!("parameter `{name}`: {message}")
                } else {
                    message
                }
            })
        })
        .map_err(|message| format!("in `{text}`: {message}")),
        _ => Err(
            "expected a number or an expression such as \"=90 * t\", with the time `t` in seconds"
                .into(),
        ),
    }
}

/// Replace every string starting with `=` by its numeric value.
pub fn substitute(
    value: &mut Value,
    parameters: &BTreeMap<String, f64>,
    path: &str,
) -> Result<(), SolidError> {
    match value {
        Value::String(text) if text.starts_with('=') => {
            let number = evaluate(&text[1..], &mut |name| {
                parameters.get(name).copied().ok_or_else(|| {
                    let known: Vec<_> = parameters.keys().map(String::as_str).collect();
                    format!("unknown parameter `{name}`; defined: {}", known.join(", "))
                })
            })
            .map_err(|message| SolidError::new(path, format!("in `{text}`: {message}")))?;
            // Whole numbers stay integers so expressions also work for counts.
            *value = if number.fract() == 0.0 && number.abs() < 1e15 {
                Value::from(number as i64)
            } else {
                serde_json::Number::from_f64(number)
                    .map(Value::Number)
                    .ok_or_else(|| SolidError::new(path, "expression result is not finite"))?
            };
            Ok(())
        }
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                substitute(item, parameters, &format!("{path}[{index}]"))?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                substitute(item, parameters, &format!("{path}.{key}"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

type Lookup<'a> = dyn FnMut(&str) -> Result<f64, String> + 'a;

fn evaluate(text: &str, lookup: &mut Lookup<'_>) -> Result<f64, String> {
    let mut parser = Parser {
        text,
        pos: 0,
        depth: 0,
        lookup,
    };
    let value = parser.sum()?;
    match parser.peek() {
        None if value.is_finite() => Ok(value),
        None => Err("result is not finite (division by zero?)".into()),
        Some(found) => Err(format!("unexpected `{found}`")),
    }
}

struct Parser<'a, 'b> {
    text: &'a str,
    pos: usize,
    depth: usize,
    lookup: &'a mut Lookup<'b>,
}

impl Parser<'_, '_> {
    fn peek(&mut self) -> Option<char> {
        let rest = &self.text[self.pos..];
        self.pos += rest.len() - rest.trim_start().len();
        self.text[self.pos..].chars().next()
    }

    fn eat(&mut self, expected: char) -> bool {
        let hit = self.peek() == Some(expected);
        if hit {
            self.pos += expected.len_utf8();
        }
        hit
    }

    fn sum(&mut self) -> Result<f64, String> {
        let mut value = self.product()?;
        loop {
            if self.eat('+') {
                value += self.product()?;
            } else if self.eat('-') {
                value -= self.product()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn product(&mut self) -> Result<f64, String> {
        let mut value = self.unary()?;
        loop {
            if self.eat('*') {
                value *= self.unary()?;
            } else if self.eat('/') {
                value /= self.unary()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn unary(&mut self) -> Result<f64, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("expression is nested too deeply".into());
        }
        let value = if self.eat('-') {
            -self.unary()?
        } else {
            self.atom()?
        };
        self.depth -= 1;
        Ok(value)
    }

    fn take(&mut self, accept: impl Fn(char) -> bool) -> &str {
        let rest = &self.text[self.pos..];
        let len = rest.find(|c| !accept(c)).unwrap_or(rest.len());
        self.pos += len;
        &rest[..len]
    }

    fn atom(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some('(') => {
                self.pos += 1;
                let value = self.sum()?;
                self.close()?;
                Ok(value)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => {
                let digits = self.take(|c| c.is_ascii_digit() || c == '.').to_string();
                digits
                    .parse()
                    .map_err(|_| format!("`{digits}` is not a number"))
            }
            Some(c) if c.is_alphabetic() || c == '_' => {
                let name = self.take(|c| c.is_alphanumeric() || c == '_').to_string();
                if self.eat('(') {
                    let mut args = vec![self.sum()?];
                    while self.eat(',') {
                        args.push(self.sum()?);
                    }
                    self.close()?;
                    call(&name, &args)
                } else if name == "pi" {
                    Ok(std::f64::consts::PI)
                } else {
                    (self.lookup)(&name)
                }
            }
            Some(c) => Err(format!("unexpected `{c}`")),
            None => Err("expression ends too early".into()),
        }
    }

    fn close(&mut self) -> Result<(), String> {
        if self.eat(')') {
            Ok(())
        } else {
            Err("missing `)`".into())
        }
    }
}

/// Trigonometry takes degrees, matching `rotate`.
fn call(name: &str, args: &[f64]) -> Result<f64, String> {
    Ok(match (name, args) {
        ("sin", [x]) => x.to_radians().sin(),
        ("cos", [x]) => x.to_radians().cos(),
        ("tan", [x]) => x.to_radians().tan(),
        ("asin", [x]) => x.asin().to_degrees(),
        ("acos", [x]) => x.acos().to_degrees(),
        ("atan", [x]) => x.atan().to_degrees(),
        ("atan2", [y, x]) => y.atan2(*x).to_degrees(),
        ("sqrt", [x]) => x.sqrt(),
        ("abs", [x]) => x.abs(),
        ("floor", [x]) => x.floor(),
        ("ceil", [x]) => x.ceil(),
        ("round", [x]) => x.round(),
        ("min", [first, rest @ ..]) => rest.iter().fold(*first, |a, b| a.min(*b)),
        ("max", [first, rest @ ..]) => rest.iter().fold(*first, |a, b| a.max(*b)),
        ("clamp", [x, low, high]) => x.min(*high).max(*low),
        _ => {
            return Err(format!(
                "no function `{name}` with {} argument(s); available: sin, cos, tan, \
                 asin, acos, atan, atan2(y, x) (degrees), sqrt, abs, floor, ceil, round, min, max, \
                 clamp(x, low, high)",
                args.len()
            ))
        }
    })
}
