//! Math types and helpers for `Create3D`.
//!
//! The engine uses `glam` as the baseline linear algebra library. Higher-level crates
//! should depend on this module rather than importing `glam` directly when possible.

pub use glam::{
    Affine2, Affine3A, DAffine2, DAffine3, DMat2, DMat3, DMat4, DQuat, DVec2, DVec3, DVec4,
    EulerRot, IVec2, IVec3, IVec4, Mat2, Mat3, Mat3A, Mat4, Quat, UVec2, UVec3, UVec4, Vec2, Vec3,
    Vec3A, Vec4,
};

/// Default world-space units are meters.
pub const DEFAULT_LENGTH_UNIT_METERS: f64 = 1.0;

/// Returns true when two vectors are approximately equal within `epsilon`.
pub fn approx_eq_vec3(a: Vec3, b: Vec3, epsilon: f32) -> bool {
    (a - b).length() <= epsilon
}

/// Returns true when two transforms are approximately equal within `epsilon`.
pub fn approx_eq_affine3(a: Affine3A, b: Affine3A, epsilon: f32) -> bool {
    approx_eq_vec3(a.translation.into(), b.translation.into(), epsilon)
        && a.matrix3.abs_diff_eq(b.matrix3, epsilon)
}

/// Lengths by the square root of the processor.
///
/// `glam` is set up for sines and the like that are the same on every machine, and with
/// these come square roots in software. Those give the very same results, several times
/// slower, which shows where millions of lengths are needed.
pub trait Length: Copy {
    /// A single coordinate.
    type Number;
    /// Same as `length`.
    fn size(self) -> Self::Number;
    /// Same as `distance`.
    fn gap(self, other: Self) -> Self::Number;
    /// Same as `normalize`.
    fn unit(self) -> Self;
    /// Same as `normalize_or`.
    fn unit_or(self, fallback: Self) -> Self;
}

macro_rules! length {
    ($($vector:ty, $number:ty;)*) => {$(
        impl Length for $vector {
            type Number = $number;

            #[inline]
            fn size(self) -> $number {
                self.dot(self).sqrt()
            }

            #[inline]
            fn gap(self, other: Self) -> $number {
                (self - other).size()
            }

            #[inline]
            fn unit(self) -> Self {
                self * self.size().recip()
            }

            #[inline]
            fn unit_or(self, fallback: Self) -> Self {
                let scale = self.size().recip();
                if scale.is_finite() && scale > 0.0 {
                    self * scale
                } else {
                    fallback
                }
            }
        }
    )*};
}

length! {
    Vec3, f32;
    DVec2, f64;
    DVec3, f64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_exactly_those_of_glam() {
        let v = DVec3::new(0.1, -0.7, 1.3e-3);
        for i in 0..1000 {
            let (v, w) = (v * f64::from(i), DVec3::new(v.y, v.z, v.x) * 3.0);
            assert_eq!(v.size(), v.length());
            assert_eq!(v.gap(w), v.distance(w));
            assert_eq!(v.unit_or(DVec3::X), v.normalize_or(DVec3::X));
            let v = v.as_vec3();
            assert_eq!(v.size(), v.length());
            assert_eq!(v.unit_or(Vec3::ZERO), v.normalize_or_zero());
            if i > 0 {
                assert_eq!(v.unit(), v.normalize());
            }
        }
    }

    #[test]
    fn approx_eq_vec3_works() {
        assert!(approx_eq_vec3(Vec3::ZERO, Vec3::new(1e-7, 0.0, 0.0), 1e-6));
        assert!(!approx_eq_vec3(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 1e-6));
    }
}
