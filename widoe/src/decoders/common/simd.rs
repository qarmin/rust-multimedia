//! Compiling hot code a second time for processors with AVX2.

#[cfg(target_arch = "x86_64")]
pub mod avx2;

/// Whether the processor has everything that [`with_avx2!`] compiles for.
#[cfg(target_arch = "x86_64")]
#[inline]
pub fn has_avx2() -> bool {
    std::is_x86_feature_detected!("avx2")
        && std::is_x86_feature_detected!("bmi1")
        && std::is_x86_feature_detected!("bmi2")
        && std::is_x86_feature_detected!("lzcnt")
}

/// Calls a function that is marked `#[inline(always)]`, as are those it calls, compiled for AVX2 if the processor has
/// it. The code is the same, the compiler only gets wider vectors and faster shifts. It has to be the last expression
/// of a function with the same result. A function that is generic over one type names it with its bound:
/// `with_avx2!(filter::<P: Pixel>(row: &mut [P]))`.
macro_rules! with_avx2 {
    ($function:ident::<$generic:ident: $bound:path>($($argument:ident: $type:ty),* $(,)?) $(-> $result:ty)?) => {{
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
            #[allow(clippy::allow_attributes, clippy::too_many_arguments, reason = "as many as the function has")]
            fn with_avx2<$generic: $bound>($($argument: $type),*) $(-> $result)? {
                $function::<$generic>($($argument),*)
            }
            if $crate::decoders::common::simd::has_avx2() {
                // SAFETY: the processor was just asked for these features.
                return unsafe { with_avx2::<$generic>($($argument),*) };
            }
        }
        $function::<$generic>($($argument),*)
    }};
    ($function:ident($($argument:ident: $type:ty),* $(,)?) $(-> $result:ty)?) => {{
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
            #[allow(clippy::allow_attributes, clippy::too_many_arguments, reason = "as many as the function has")]
            fn with_avx2($($argument: $type),*) $(-> $result)? {
                $function($($argument),*)
            }
            if $crate::decoders::common::simd::has_avx2() {
                // SAFETY: the processor was just asked for these features.
                return unsafe { with_avx2($($argument),*) };
            }
        }
        $function($($argument),*)
    }};
}
pub(crate) use with_avx2;
