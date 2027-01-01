/// Smaller differences of a color, of 255, are not seen.
const SEEN: u8 = 10;

/// Whether two PNG files show the same to the eye.
///
/// Computing a mesh again can shift single pixels along edges. What counts is a spot of at least
/// three by three.
pub fn look_alike(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    let decode = |png| image::load_from_memory(png).map(|image| image.to_rgb8());
    let (Ok(a), Ok(b)) = (decode(a), decode(b)) else {
        return false;
    };
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let width = a.width() as usize;
    // For each pixel of the row above and this one: how many to the left and up have changed.
    let mut up = vec![0u32; width];
    for (a, b) in a.rows().zip(b.rows()) {
        let mut beside = 0;
        for (up, (a, b)) in up.iter_mut().zip(a.zip(b)) {
            let changed = (0..3).any(|i| a.0[i].abs_diff(b.0[i]) > SEEN);
            *up = if changed { *up + 1 } else { 0 };
            beside = if *up >= 3 { beside + 1 } else { 0 };
            if beside == 3 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage};

    #[test]
    fn single_pixels_do_not_change_a_picture() {
        let draw = |size: u32, spots: &[[u32; 4]]| {
            let mut image = RgbImage::from_pixel(size, 20, Rgb([200, 200, 200]));
            for [x, y, width, height] in spots {
                for (x, y) in (0..width * height).map(|i| (x + i % width, y + i / width)) {
                    image.put_pixel(x, y, Rgb([180, 200, 200]));
                }
            }
            let mut png = std::io::Cursor::new(Vec::new());
            image.write_to(&mut png, ImageFormat::Png).expect("png");
            png.into_inner()
        };
        let plain = draw(30, &[]);
        assert!(look_alike(&plain, &draw(30, &[])));
        assert!(look_alike(
            &plain,
            &draw(30, &[[0, 4, 30, 2], [7, 0, 2, 20]])
        ));
        assert!(!look_alike(&plain, &draw(30, &[[27, 17, 3, 3]])));
        assert!(!look_alike(&plain, &draw(31, &[])));
        assert!(!look_alike(&plain, b"no picture"));
    }
}
