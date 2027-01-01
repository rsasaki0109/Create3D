use std::f64::consts::TAU;

use serde::Deserialize;

use crate::{Interpolation, MAX_DURATION};

/// Keys written per wave cycle, as long as that is not too many.
const KEYS_PER_CYCLE: u32 = 48;
const FEWEST_PER_CYCLE: u32 = 24;
/// Fewer keys rather than keys closer than this, in seconds.
const SHORTEST: f64 = 2e-3;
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

impl Motion {
    /// Straight lines between many keys.
    pub fn dense(keys: Vec<[f64; 2]>) -> Self {
        Self {
            keys: Some(keys),
            wave: None,
            ease: Some(Interpolation::Linear),
        }
    }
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

impl Wave {
    fn keys(&self, duration: f64) -> Vec<[f64; 2]> {
        let fine = self.cycles * KEYS_PER_CYCLE;
        let per_cycle = if fine < MAX_KEYS as u32 && duration / f64::from(fine) > SHORTEST {
            KEYS_PER_CYCLE
        } else {
            FEWEST_PER_CYCLE
        };
        let step = duration / f64::from(self.cycles * per_cycle);
        // Keys on the crests and troughs, whatever the phase, so that none is cut off.
        let ahead = (self.phase / 360.0 * f64::from(per_cycle)).rem_euclid(1.0);
        let value = |time: f64| {
            let turn = f64::from(self.cycles) * time / duration + self.phase / 360.0;
            self.center + self.swing * (turn * TAU).sin()
        };
        // The last key repeats the first exactly.
        let ends = [0.0, duration].map(|time| [time, value(0.0)]);
        let between = (1..=self.cycles * per_cycle)
            .map(|k| (f64::from(k) - ahead) * step)
            .filter(|time| time.min(duration - time) > (step * 0.1).max(SHORTEST))
            .map(|time| [time, value(time)]);
        let first = std::iter::once(ends[0]);
        first.chain(between).chain([ends[1]]).collect()
    }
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
                let most = MAX_KEYS as u32 / FEWEST_PER_CYCLE;
                if wave.cycles == 0 || wave.cycles > most {
                    return Err(format!("`cycles` must be 1 to {most}"));
                }
                (Interpolation::Smooth, wave.keys(duration))
            }
            _ => return Err("give one of `keys`, `wave`, and `formula`".into()),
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
        assert_eq!(keys.len(), 97);
        assert_eq!(keys[0], [0.0, 7.0]);
        assert_eq!(keys[96], [2.0, 7.0]);
        assert!((keys[24][1] - 3.0).abs() < 1e-9);
    }

    #[test]
    fn waves_are_close_to_the_formula() {
        let motion: Motion =
            serde_json::from_str(r#"{"wave":{"swing":30,"cycles":3,"phase":20}}"#).expect("json");
        let (interpolation, keys) = motion.keys(2.0, 1.0, None).expect("wave");
        let track = crate::Track {
            target: (),
            interpolation,
            keys,
        };
        for i in 0..=1000 {
            let time = f64::from(i) * 0.002;
            let exact = 30.0 * ((time * 1.5 + 20.0 / 360.0) * TAU).sin();
            let off = track.sample(time, 2.0) - exact;
            assert!(off.abs() < 3e-3, "{off} degrees at {time} s");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        let error = |json: &str| keys(json, Some([-1.0, 1.0])).expect_err("must fail");
        assert!(error(r#"{}"#).contains("one of"));
        assert!(error(r#"{"keys":[[0,0],[3,0]]}"#).contains("outside the clip"));
        assert!(error(r#"{"keys":[[1,0],[1,1]]}"#).contains("increase"));
        assert!(error(r#"{"keys":[[0,0],[1,1.5]]}"#).contains("limits"));
        assert!(error(r#"{"wave":{"swing":1,"cycles":0}}"#).contains("cycles"));
        assert!(error(r#"{"keys":[[0,0]],"ease":"bounce"}"#).contains("smooth"));
    }
}
