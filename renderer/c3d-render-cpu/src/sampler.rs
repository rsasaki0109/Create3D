//! Well spread random numbers.
//!
//! Sobol points, scrambled per pixel and purpose (Burley, "Practical Hash-based Owen
//! Scrambling", 2020). They cover the possibilities evenly, so images get smooth with
//! far fewer samples than independent random numbers need.

pub(crate) struct Sampler {
    index: u32,
    seed: u32,
    /// Counts the decisions made along one path.
    purpose: u32,
}

impl Sampler {
    pub(crate) fn new(index: u32, pixel: u32) -> Self {
        Self {
            index,
            seed: hash(pixel),
            purpose: 0,
        }
    }

    /// Two numbers from 0 up to, but not including, 1.
    pub(crate) fn pair(&mut self) -> [f32; 2] {
        self.purpose += 1;
        let seed = hash(self.seed ^ self.purpose.wrapping_mul(0x9e37_79b9));
        let index = scramble(self.index, seed);
        let x = index.reverse_bits();
        let mut y = 0;
        let (mut bits, mut column) = (index, 1u32 << 31);
        while bits != 0 {
            if bits & 1 != 0 {
                y ^= column;
            }
            bits >>= 1;
            column ^= column >> 1;
        }
        [scramble(x, hash(seed ^ 1)), scramble(y, hash(seed ^ 2))]
            .map(|v| (v >> 8) as f32 / (1u32 << 24) as f32)
    }
}

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// Owen scrambling: shuffles while keeping points evenly spread.
fn scramble(x: u32, seed: u32) -> u32 {
    let mut x = x.reverse_bits();
    x = x.wrapping_add(seed);
    x ^= x.wrapping_mul(0x6c50_b47c);
    x ^= x.wrapping_mul(0xb82f_1e52);
    x ^= x.wrapping_mul(0xc7af_e638);
    x ^= x.wrapping_mul(0x8d22_f6e6);
    x.reverse_bits()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_fill_every_cell_once() {
        for (pixel, skip) in [(0, 0), (1, 2), (99, 5)] {
            // 16 points put exactly one in each cell of 16x1, 4x4, and 1x16 grids.
            for (columns, rows) in [(16, 1), (4, 4), (1, 16)] {
                let mut seen = [0; 16];
                for index in 0..16 {
                    let mut sampler = Sampler::new(index, pixel);
                    for _ in 0..skip {
                        sampler.pair();
                    }
                    let [x, y] = sampler.pair();
                    let cell = (y * rows as f32) as usize * columns + (x * columns as f32) as usize;
                    seen[cell] += 1;
                }
                assert_eq!(seen, [1; 16], "{pixel} {columns}x{rows}");
            }
        }
    }
}
