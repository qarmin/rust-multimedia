//! Functions of floating point numbers that `core` lacks, under the names of the standard library. Computed by `libm`, so the last bits may differ from a build with `std`.

pub(crate) trait Float: Copy {
    fn acos(self) -> Self;
    fn atan(self) -> Self;
    fn atan2(self, x: Self) -> Self;
    fn ceil(self) -> Self;
    fn cos(self) -> Self;
    fn exp(self) -> Self;
    fn exp2(self) -> Self;
    fn floor(self) -> Self;
    fn hypot(self, other: Self) -> Self;
    fn ln(self) -> Self;
    fn log10(self) -> Self;
    fn log2(self) -> Self;
    fn mul_add(self, factor: Self, term: Self) -> Self;
    fn powf(self, exponent: Self) -> Self;
    fn powi(self, exponent: i32) -> Self;
    fn round(self) -> Self;
    fn round_ties_even(self) -> Self;
    fn sin(self) -> Self;
    fn sin_cos(self) -> (Self, Self);
    fn sqrt(self) -> Self;
    fn tan(self) -> Self;
}

macro_rules! float {
    ($type:ty, powf: $powf:path, sin_cos: $sin_cos:path, $($name:ident($($argument:ident),*): $function:path;)*) => {
        impl Float for $type {
            $(#[inline]
            fn $name(self, $($argument: Self),*) -> Self {
                $function(self, $($argument),*)
            })*

            #[inline]
            fn powf(self, exponent: Self) -> Self {
                $powf(self, exponent)
            }

            #[inline]
            fn powi(self, exponent: i32) -> Self {
                $powf(self, exponent as Self)
            }

            #[inline]
            fn sin_cos(self) -> (Self, Self) {
                $sin_cos(self)
            }
        }
    };
}

float! {
    f32, powf: libm::powf, sin_cos: libm::sincosf,
    acos(): libm::acosf;
    atan(): libm::atanf;
    atan2(x): libm::atan2f;
    ceil(): libm::ceilf;
    cos(): libm::cosf;
    exp(): libm::expf;
    exp2(): libm::exp2f;
    floor(): libm::floorf;
    hypot(other): libm::hypotf;
    ln(): libm::logf;
    log10(): libm::log10f;
    log2(): libm::log2f;
    mul_add(factor, term): libm::fmaf;
    round(): libm::roundf;
    round_ties_even(): libm::roundevenf;
    sin(): libm::sinf;
    sqrt(): libm::sqrtf;
    tan(): libm::tanf;
}

float! {
    f64, powf: libm::pow, sin_cos: libm::sincos,
    acos(): libm::acos;
    atan(): libm::atan;
    atan2(x): libm::atan2;
    ceil(): libm::ceil;
    cos(): libm::cos;
    exp(): libm::exp;
    exp2(): libm::exp2;
    floor(): libm::floor;
    hypot(other): libm::hypot;
    ln(): libm::log;
    log10(): libm::log10;
    log2(): libm::log2;
    mul_add(factor, term): libm::fma;
    round(): libm::round;
    round_ties_even(): libm::roundeven;
    sin(): libm::sin;
    sqrt(): libm::sqrt;
    tan(): libm::tan;
}
