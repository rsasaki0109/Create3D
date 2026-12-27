use std::f64::consts::TAU;

use serde::Deserialize;

use crate::{Interpolation, MAX_DURATION};

/// Keys written per wave cycle.
const KEYS_PER_CYCLE: u32 = 24;
/// Turns or meters; far beyond use, but keeps baking bounded.
const MAX_VALUE: f64 = 360_000.0;
const MAX_KEYS: usize = 20_000;

/// Motion of one joint as an author writes it: degrees or meters.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    /// `[seconds, value]` pairs.
    pub keys: Option<Vec<[f64; 2]>>,
    /// Repeating swing instead of keys.
    pub wave: Option<Wave>,
    /// How values move between keys.
    pub ease: Option<Interpolation>,
}

/// `center + swing * sin(360 * cycles * t / duration + phase)`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wave {
    /// Middle value.
    #[serde(default)]
    pub center: f64,
    /// Largest distance from the middle.
    pub swing: f64,
    /// Whole swings per clip, so that it loops.
    #[serde(default = "one")]
    pub cycles: u32,
    /// Head start in degrees.
    #[serde(default)]
    pub phase: f64,
}

fn one() -> u32 {
    1
}

impl Motion {
    /// Check the motion and turn it into keys, multiplying values by `unit`.
    ///
    /// `limits` are in converted units.
    pub fn keys(
        &self,
        duration: f64,
        unit: f64,
        limits: Option<[f64; 2]>,
    ) -> Result<(Interpolation, Vec<[f64; 2]>), String> {
        if !(duration > 0.0 && duration <= MAX_DURATION) {
            return Err(format!(
                "`duration` must be above 0 and at most {MAX_DURATION} seconds"
            ));
        }
        let (interpolation, keys) = match (&self.keys, &self.wave) {
            (Some(keys), None) => (self.ease.unwrap_or_default(), keys.clone()),
            (None, Some(_)) if self.ease.is_some() => {
                return Err("`ease` only applies to `keys`".into())
            }
            (None, Some(wave)) => {
                let count = wave.cycles.saturating_mul(KEYS_PER_CYCLE);
                if wave.cycles == 0 || count as usize > MAX_KEYS {
                    return Err(format!(
                        "`cycles` must be 1 to {}",
                        MAX_KEYS as u32 / KEYS_PER_CYCLE
                    ));
                }
                let keys = (0..=count).map(|k| {
                    // The last key repeats the first exactly.
                    let turn = f64::from(k % KEYS_PER_CYCLE) / f64::from(KEYS_PER_CYCLE);
                    let angle = (turn + wave.phase / 360.0) * TAU;
                    [
                        duration * (f64::from(k) / f64::from(count)),
                        wave.center + wave.swing * angle.sin(),
                    ]
                });
                (Interpolation::Smooth, keys.collect())
            }
            _ => return Err("give either `keys` or `wave`".into()),
        };
        if keys.is_empty() || keys.len() > MAX_KEYS {
            return Err(format!("expected 1 to {MAX_KEYS} keys"));
        }
        if let Some([time, _]) = keys.iter().find(|[t, _]| !(0.0..=duration).contains(t)) {
            return Err(format!(
                "key at {time} s is outside the clip, which lasts {duration} s"
            ));
        }
        if let Some(pair) = keys.windows(2).find(|w| w[1][0] - w[0][0] < 1e-3) {
            return Err(format!(
                "key times must increase by at least 0.001 s: {} then {}; \
                 use \"ease\": \"step\" for jumps",
                pair[0][0], pair[1][0]
            ));
        }
        for [time, value] in &keys {
            if value.is_nan() || value.abs() > MAX_VALUE {
                return Err(format!("value {value} at {time} s is out of range"));
            }
            if let Some([low, high]) = limits {
                let slack = 1e-9 * (high - low);
                if value * unit < low - slack || value * unit > high + slack {
                    return Err(format!(
                        "value {value:.4} at {time:.3} s is outside the joint limits {:.4} to {:.4}",
                        low / unit,
                        high / unit
                    ));
                }
            }
        }
        let keys = keys.into_iter().map(|[t, v]| [t, v * unit]).collect();
        Ok((interpolation, keys))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(json: &str, limits: Option<[f64; 2]>) -> Result<Vec<[f64; 2]>, String> {
        let motion: Motion = serde_json::from_str(json).map_err(|err| err.to_string())?;
        motion.keys(2.0, 1.0, limits).map(|(_, keys)| keys)
    }

    #[test]
    fn waves_become_closed_keys() {
        let keys = keys(
            r#"{"wave":{"center":5,"swing":2,"cycles":2,"phase":90}}"#,
            None,
        )
        .expect("wave");
        assert_eq!(keys.len(), 49);
        assert_eq!(keys[0], [0.0, 7.0]);
        assert_eq!(keys[48], [2.0, 7.0]);
        assert!((keys[12][1] - 3.0).abs() < 1e-9);
    }

    #[test]
    fn mistakes_are_explained() {
        let error = |json: &str| keys(json, Some([-1.0, 1.0])).expect_err("must fail");
        assert!(error(r#"{}"#).contains("either"));
        assert!(error(r#"{"keys":[[0,0],[3,0]]}"#).contains("outside the clip"));
        assert!(error(r#"{"keys":[[1,0],[1,1]]}"#).contains("increase"));
        assert!(error(r#"{"keys":[[0,0],[1,1.5]]}"#).contains("limits"));
        assert!(error(r#"{"wave":{"swing":1,"cycles":0}}"#).contains("cycles"));
        assert!(error(r#"{"keys":[[0,0]],"ease":"bounce"}"#).contains("smooth"));
    }
}
