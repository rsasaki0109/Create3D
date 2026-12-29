//! Animated GIFs of rendered frames.
//!
//! All frames share one palette, which is computed once and does not flicker, and
//! each frame only stores the pixels that changed.

use std::borrow::Cow;
use std::collections::HashMap;

use c3d_core::parallel::parallel_map;
use color_quant::NeuQuant;
use image::RgbImage;

/// Palette entry that shows the previous frame.
const UNCHANGED: u8 = 255;
/// Palette entries kept for colors that fit no other entry.
const RESERVED: u8 = 24;
/// Colors looked at when choosing the palette.
const SAMPLES: usize = 150_000;

/// Encode an endless loop. Each frame has a delay in hundredths of a second.
pub(crate) fn encode(frames: &[(RgbImage, u16)]) -> Result<Vec<u8>, gif::EncodingError> {
    let Some((first, _)) = frames.first() else {
        return Ok(Vec::new());
    };
    let (width, height) = (first.width() as u16, first.height() as u16);
    let (palette, index_of) = palette(frames);
    let indexed = parallel_map(frames, |(image, _)| {
        image.pixels().map(|p| index_of[&p.0]).collect::<Vec<u8>>()
    });

    let mut bytes = Vec::new();
    let mut encoder = gif::Encoder::new(&mut bytes, width, height, &palette)?;
    encoder.set_repeat(gif::Repeat::Infinite)?;
    for (i, (_, delay)) in frames.iter().enumerate() {
        let previous = i.checked_sub(1).map(|i| indexed[i].as_slice());
        let mut frame = changes(&indexed[i], previous, usize::from(width));
        frame.delay = *delay;
        encoder.write_frame(&frame)?;
    }
    drop(encoder);
    Ok(bytes)
}

/// Up to 255 colors, and the closest of them for every color in the frames.
fn palette(frames: &[(RgbImage, u16)]) -> (Vec<u8>, HashMap<[u8; 3], u8>) {
    let counts = parallel_map(frames, |(image, _)| {
        let mut counts: HashMap<[u8; 3], u32> = HashMap::new();
        for pixel in image.pixels() {
            *counts.entry(pixel.0).or_default() += 1;
        }
        counts
    });
    let mut total: HashMap<[u8; 3], u32> = HashMap::new();
    for (color, count) in counts.into_iter().flatten() {
        let sum = total.entry(color).or_default();
        *sum = sum.saturating_add(count);
    }
    let mut colors: Vec<([u8; 3], u32)> = total.into_iter().collect();
    // Hash maps have no fixed order, and equal input should give equal files.
    colors.sort_unstable();
    if colors.len() <= usize::from(UNCHANGED) {
        let palette = colors.iter().flat_map(|(color, _)| *color).collect();
        let index_of = colors.iter().zip(0..).map(|((c, _), i)| (*c, i));
        return (palette, index_of.collect());
    }
    // Damped, so that large areas do not take the whole palette.
    let samples: Vec<u8> = colors
        .iter()
        .flat_map(|([r, g, b], count)| {
            let weight = f64::from(*count).powf(0.6).ceil() as usize;
            std::iter::repeat_n([*r, *g, *b, 255], weight).flatten()
        })
        .collect();
    let skip = (samples.len() / 4 / SAMPLES).clamp(1, 30) as i32;
    let quantizer = NeuQuant::new(skip, usize::from(UNCHANGED - RESERVED), &samples);
    let mut palette = quantizer.color_map_rgb();
    let mut closest = parallel_map(&colors, |(color, _)| {
        let index = quantizer.index_of(&[color[0], color[1], color[2], 255]);
        (index as u8, distance(*color, &palette[index * 3..]))
    });
    // The quantizer drops rare colors, however far off they are. Give those that fit
    // worst a place of their own.
    for index in UNCHANGED - RESERVED..UNCHANGED {
        let worst = (0..colors.len()).max_by_key(|i| closest[*i].1).unwrap_or(0);
        let added = colors[worst].0;
        palette.extend(added);
        for ((color, _), closest) in colors.iter().zip(&mut closest) {
            let distance = distance(*color, &added);
            if distance < closest.1 {
                *closest = (index, distance);
            }
        }
    }
    let index_of = colors.iter().zip(closest).map(|((c, _), (i, _))| (*c, i));
    (palette, index_of.collect())
}

fn distance(a: [u8; 3], b: &[u8]) -> u32 {
    (0..3).map(|i| u32::from(a[i].abs_diff(b[i])).pow(2)).sum()
}

/// The rectangle that changed, with unchanged pixels in it left out.
fn changes(now: &[u8], previous: Option<&[u8]>, width: usize) -> gif::Frame<'static> {
    let changed = |i: usize| previous.is_none_or(|previous| previous[i] != now[i]);
    let (mut left, mut right, mut top, mut bottom) = (width, 0, usize::MAX, 0);
    for i in (0..now.len()).filter(|i| changed(*i)) {
        let (x, y) = (i % width, i / width);
        (left, right) = (left.min(x), right.max(x + 1));
        (top, bottom) = (top.min(y), bottom.max(y + 1));
    }
    if right == 0 {
        // Nothing moved; a frame still needs a pixel.
        (left, right, top, bottom) = (0, 1, 0, 1);
    }
    let buffer: Vec<u8> = (top..bottom)
        .flat_map(|y| (left..right).map(move |x| y * width + x))
        .map(|i| if changed(i) { now[i] } else { UNCHANGED })
        .collect();
    gif::Frame {
        left: left as u16,
        top: top as u16,
        width: (right - left) as u16,
        height: (bottom - top) as u16,
        dispose: gif::DisposalMethod::Keep,
        transparent: Some(UNCHANGED),
        buffer: Cow::Owned(buffer),
        ..gif::Frame::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifDecoder;
    use image::{AnimationDecoder, Rgb};

    /// Largest difference in a color channel after decoding.
    fn error(frames: &[(RgbImage, u16)]) -> u8 {
        let bytes = encode(frames).expect("encode");
        let decoder = GifDecoder::new(std::io::Cursor::new(bytes)).expect("decode");
        let decoded = decoder.into_frames().collect_frames().expect("frames");
        assert_eq!(decoded.len(), frames.len());
        let pixels = decoded
            .iter()
            .zip(frames)
            .flat_map(|(decoded, (image, delay))| {
                assert_eq!(
                    decoded.delay().numer_denom_ms(),
                    (u32::from(*delay) * 10, 1)
                );
                decoded.buffer().pixels().zip(image.pixels())
            });
        pixels
            .flat_map(|(a, b)| (0..3).map(|c| a.0[c].abs_diff(b.0[c])))
            .max()
            .expect("pixels")
    }

    #[test]
    fn few_colors_survive_exactly() {
        let dot = |at: u32| {
            RgbImage::from_fn(40, 30, |x, y| {
                Rgb(if (x, y) == (at, 7) {
                    [0, 255, 250]
                } else {
                    [30, 30, 30]
                })
            })
        };
        // The third frame repeats the second.
        let frames = [(dot(3), 5), (dot(9), 7), (dot(9), 7)];
        assert_eq!(error(&frames), 0);
    }

    #[test]
    fn small_vivid_details_survive_many_colors() {
        let frame = |shift: u32| {
            RgbImage::from_fn(128, 128, |x, y| {
                Rgb(if x < 3 && y < 3 {
                    [0, 255, 250]
                } else {
                    let v = (x + shift) as u8;
                    [v, v, v.saturating_add(y as u8 / 8)]
                })
            })
        };
        let frames = [(frame(0), 4), (frame(20), 4)];
        assert!(error(&frames) < 24, "{}", error(&frames));
    }
}
