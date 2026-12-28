//! Runs inner loops in a build for newer processors when the one at hand can do it.
//!
//! The same code is compiled a second time, for AVX2 and the bit instructions that came with it. It does the same operations in the same order, so both builds give the same results. Other architectures have what they need in their usual build.

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
mod avx2;
mod vector;

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
pub(crate) use avx2::Avx2;
pub(crate) use vector::{Plain, Single, Vectors};

/// Calls a function, in the newer build if possible: `dispatch!(function, (argument: type, ...) -> result)`, with its generics in brackets in front.
///
/// The function has to be `#[inline(always)]` together with all that it calls, because only then it is compiled for the newer processor. Not everything gets faster: loops where every value depends on the one before can get slower, so measure.
///
/// With `vectors` behind the function it gets a kind of [`Vectors`] as its first argument.
macro_rules! dispatch {
    ($([$($generic:ident: $bound:path),*])? $function:path, ($($argument:ident: $type:ty),*) $(-> $result:ty)?) => {{
        #[cfg(all(feature = "simd", target_arch = "x86_64"))]
        #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
        fn newer $(<$($generic: $bound),*>)? ($($argument: $type),*) $(-> $result)? {
            $function($($argument),*)
        }

        #[cfg(all(feature = "simd", target_arch = "x86_64"))]
        if $crate::simd::Avx2::detect().is_some() {
            #[expect(unsafe_code, reason = "code for another processor has no safe interface")]
            // SAFETY: the processor has all features that the function is compiled for.
            unsafe {
                newer($($argument),*)
            }
        } else {
            $function($($argument),*)
        }
        #[cfg(not(all(feature = "simd", target_arch = "x86_64")))]
        $function($($argument),*)
    }};
    ($function:path, vectors, ($($argument:ident: $type:ty),*)) => {{
        #[cfg(all(feature = "simd", target_arch = "x86_64"))]
        #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
        fn newer(vectors: $crate::simd::Avx2, $($argument: $type),*) {
            $function(vectors, $($argument),*);
        }

        #[cfg(all(feature = "simd", target_arch = "x86_64"))]
        if let Some(vectors) = $crate::simd::Avx2::detect() {
            #[expect(unsafe_code, reason = "code for another processor has no safe interface")]
            // SAFETY: the processor has all features that the function is compiled for.
            unsafe {
                newer(vectors, $($argument),*);
            }
        } else {
            $function($crate::simd::Plain, $($argument),*);
        }
        #[cfg(not(all(feature = "simd", target_arch = "x86_64")))]
        $function($crate::simd::Plain, $($argument),*);
    }};
}

pub(crate) use dispatch;
