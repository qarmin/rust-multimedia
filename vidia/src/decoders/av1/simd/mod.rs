//! Kernels for the vendored rav1d, chosen at run time. Every one stays bit exact with its scalar original.

#![cfg_attr(
    target_arch = "x86_64",
    expect(
        clippy::cast_ptr_alignment,
        reason = "only the unaligned loads and stores take these pointers"
    )
)]
#![cfg_attr(
    target_arch = "x86_64",
    expect(
        clippy::indexing_slicing,
        reason = "indices are bounded by the sizes of blocks and filters; a mistake is caught by `Guarded`"
    )
)]
#![cfg_attr(
    target_arch = "x86_64",
    expect(
        clippy::inline_always,
        reason = "code outside of a function with AVX2 has to be a part of it to use AVX2"
    )
)]

/// Calls a function that is marked `#[inline(always)]`, compiled for AVX2 if the CPU has it. The code is the same, the compiler only gets wider vectors.
macro_rules! with_avx2 {
    ($function:ident::<$depth:ident $(, const $constant:ident)*>($($argument:ident: $type:ty),* $(,)?) $(-> $result:ty)?) => {{
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
            #[allow(clippy::allow_attributes, clippy::too_many_arguments, reason = "as many as the function has")]
            fn with_avx2<$depth: BitDepth $(, const $constant: usize)*>($($argument: $type),*) $(-> $result)? {
                $function::<$depth $(, { $constant })*>($($argument),*)
            }
            if crate::decoders::common::simd::has_avx2() {
                // SAFETY: Support for all of these was just detected.
                return unsafe { with_avx2::<$depth $(, { $constant })*>($($argument),*) };
            }
        }
        $function::<$depth $(, { $constant })*>($($argument),*)
    }};
}

#[cfg(target_arch = "x86_64")]
pub(crate) mod cdef_avx2;
#[cfg(target_arch = "x86_64")]
pub(crate) mod itx_avx2;
#[cfg(target_arch = "x86_64")]
pub(crate) mod mc_avx2;
#[cfg(target_arch = "x86_64")]
pub(crate) mod msac_sse2;
#[cfg(target_arch = "x86_64")]
pub(crate) mod wiener_avx2;
#[cfg(target_arch = "x86_64")]
pub(crate) use mc_avx2::Sample;

/// A sample of a picture; only the kernels need more than this.
#[cfg(not(target_arch = "x86_64"))]
pub(crate) trait Sample {}
#[cfg(not(target_arch = "x86_64"))]
impl Sample for u8 {}
#[cfg(not(target_arch = "x86_64"))]
impl Sample for u16 {}
