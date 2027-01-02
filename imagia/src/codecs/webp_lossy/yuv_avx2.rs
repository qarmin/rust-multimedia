//! Chroma upsampling and conversion to RGB in one step, 32 pixels at once. The products are those of libwebp's `VP8YuvToRgb32_SSE41`: the high half
//! of a 16-bit product with the sample in the upper byte.

use core::arch::x86_64::{
    __m256i, _mm256_add_epi16, _mm256_adds_epu16, _mm256_and_si256, _mm256_broadcastsi128_si256, _mm256_cvtepu8_epi16, _mm256_loadu_si256, _mm256_mulhi_epu16, _mm256_or_si256, _mm256_packus_epi16, _mm256_permute2x128_si256, _mm256_set1_epi16, _mm256_set1_epi8, _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_slli_epi16, _mm256_srai_epi16, _mm256_srli_epi16, _mm256_storeu_si256, _mm256_sub_epi16, _mm256_subs_epu16, _mm256_unpackhi_epi16, _mm256_unpackhi_epi8, _mm256_unpacklo_epi16, _mm256_unpacklo_epi8, _mm_loadu_si128,
};

/// Pixels of a step.
const STEP: usize = 32;
/// Samples of chroma that a step begins with, and those it reads, as the last pixel needs its neighbour.
const CHROMA_STEP: usize = STEP / 2;
const CHROMA_READ: usize = CHROMA_STEP + 1;

/// The nearest row of a plane of chroma, and the one behind it.
pub(super) type Rows<'a> = [&'a [u8]; 2];

/// All pixels of a row but the first one, which has no neighbour on the left. `BPP` is 3 or 4, with opaque pixels.
#[target_feature(enable = "avx2")]
pub(super) fn fill_row_but_first<const BPP: usize>(row: &mut [u8], y: &[u8], u: Rows<'_>, v: Rows<'_>) {
    let Some(y) = y.get(1..) else { return };
    let row = &mut row[BPP..][..y.len() * BPP];
    let columns = [u[0], u[1], v[0], v[1]].iter().map(|row| row.len()).min().unwrap_or(0);
    // every step but the last one leaves a sample for its last pixel
    let whole = (y.len() / STEP).min(columns.saturating_sub(1) / CHROMA_STEP);
    for step in 0..whole {
        // SAFETY: `whole` steps of pixels, of luma and of chroma, with one sample more, are in the rows.
        unsafe {
            let chroma = |row: &[u8]| row.as_ptr().add(step * CHROMA_STEP);
            convert::<BPP>(
                row.as_mut_ptr().add(step * STEP * BPP),
                y.as_ptr().add(step * STEP),
                u.map(chroma),
                v.map(chroma),
            );
        }
    }

    let (pixels, y) = (&mut row[whole * STEP * BPP..], &y[whole * STEP..]);
    for (i, (pixels, y)) in pixels.chunks_mut(STEP * BPP).zip(y.chunks(STEP)).enumerate() {
        let part = |row: &[u8]| {
            let mut part = [0; CHROMA_READ];
            let rest = &row[(whole + i) * CHROMA_STEP..];
            let n = rest.len().min(CHROMA_READ);
            part[..n].copy_from_slice(&rest[..n]);
            part[n..].fill(rest[n - 1]);
            part
        };
        let mut last_y = [0; STEP];
        last_y[..y.len()].copy_from_slice(y);
        let (u, v) = (u.map(part), v.map(part));
        let mut last = [0; STEP * 4];
        // SAFETY: the arrays have the room of a step.
        unsafe {
            convert::<BPP>(
                last.as_mut_ptr(),
                last_y.as_ptr(),
                u.each_ref().map(|part| part.as_ptr()),
                v.each_ref().map(|part| part.as_ptr()),
            );
        }
        pixels.copy_from_slice(&last[..pixels.len()]);
    }
}

/// Where a step reads the nearest row of a plane of chroma and the one behind it.
type Samples = [*const u8; 2];

/// One step.
///
/// # Safety
/// `pixels` has room for [`STEP`] pixels, as many can be read from `y` and [`CHROMA_READ`] samples from each row of `u` and `v`.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn convert<const BPP: usize>(pixels: *mut u8, y: *const u8, u: Samples, v: Samples) {
    let zero = _mm256_setzero_si256();
    // SAFETY: as the caller promises.
    let (y, u, v) = unsafe { (_mm256_loadu_si256(y.cast()), upsample(u), upsample(v)) };
    // unpacking keeps the halves of 128 bits apart, which the packs at the end undo
    let low = to_rgb(_mm256_unpacklo_epi8(zero, y), u[0], v[0]);
    let high = to_rgb(_mm256_unpackhi_epi8(zero, y), u[1], v[1]);
    let [r, g, b] = [
        _mm256_packus_epi16(low[0], high[0]),
        _mm256_packus_epi16(low[1], high[1]),
        _mm256_packus_epi16(low[2], high[2]),
    ];
    let pixels: *mut __m256i = pixels.cast();
    if BPP == 4 {
        let opaque = _mm256_set1_epi8(-1);
        let rg = [_mm256_unpacklo_epi8(r, g), _mm256_unpackhi_epi8(r, g)];
        let ba = [_mm256_unpacklo_epi8(b, opaque), _mm256_unpackhi_epi8(b, opaque)];
        let (p0, p1) = (_mm256_unpacklo_epi16(rg[0], ba[0]), _mm256_unpackhi_epi16(rg[0], ba[0]));
        let (p2, p3) = (_mm256_unpacklo_epi16(rg[1], ba[1]), _mm256_unpackhi_epi16(rg[1], ba[1]));
        // SAFETY: 4 times 32 bytes are 32 pixels.
        unsafe {
            _mm256_storeu_si256(pixels, _mm256_permute2x128_si256::<0x20>(p0, p1));
            _mm256_storeu_si256(pixels.add(1), _mm256_permute2x128_si256::<0x20>(p2, p3));
            _mm256_storeu_si256(pixels.add(2), _mm256_permute2x128_si256::<0x31>(p0, p1));
            _mm256_storeu_si256(pixels.add(3), _mm256_permute2x128_si256::<0x31>(p2, p3));
        }
        return;
    }
    let third = |k: usize| {
        let [from_r, from_g, from_b] = INTERLEAVE[k];
        let of_others = _mm256_or_si256(
            _mm256_shuffle_epi8(r, spread(&from_r)),
            _mm256_shuffle_epi8(b, spread(&from_b)),
        );
        _mm256_or_si256(_mm256_shuffle_epi8(g, spread(&from_g)), of_others)
    };
    let (p0, p1, p2) = (third(0), third(1), third(2));
    // SAFETY: 3 times 32 bytes are 32 pixels.
    unsafe {
        _mm256_storeu_si256(pixels, _mm256_permute2x128_si256::<0x20>(p0, p1));
        _mm256_storeu_si256(pixels.add(1), _mm256_permute2x128_si256::<0x30>(p2, p0));
        _mm256_storeu_si256(pixels.add(2), _mm256_permute2x128_si256::<0x31>(p1, p2));
    }
}

/// For each third of 48 bytes and each channel where its bytes come from; those of the other channels get a zero.
const INTERLEAVE: [[[i8; 16]; 3]; 3] = {
    let mut masks = [[[-1; 16]; 3]; 3];
    let mut i = 0;
    while i < 48 {
        masks[i / 16][i % 3][i % 16] = (i / 3) as i8;
        i += 1;
    }
    masks
};

#[inline]
#[target_feature(enable = "avx2")]
fn spread(mask: &[i8; 16]) -> __m256i {
    // SAFETY: an unaligned load of all of `mask`.
    _mm256_broadcastsi128_si256(unsafe { _mm_loadu_si128(mask.as_ptr().cast()) })
}

/// A plane of chroma at full width: every pixel takes 9 parts of its own sample, 3 of each neighbour and 1 of the diagonal one. In the upper
/// bytes, pixels 0 to 7 and 16 to 23 in the first vector.
///
/// # Safety
/// [`CHROMA_READ`] samples can be read from each row.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn upsample([near, far]: Samples) -> [__m256i; 2] {
    let columns = |at: usize| {
        // SAFETY: 16 samples from the first or the second one on.
        let load = |row: *const u8| unsafe { _mm256_cvtepu8_epi16(_mm_loadu_si128(row.add(at).cast())) };
        let near = load(near);
        _mm256_add_epi16(_mm256_add_epi16(near, near), _mm256_add_epi16(near, load(far)))
    };
    let (left, right) = (columns(0), columns(1));
    let sum = _mm256_add_epi16(_mm256_add_epi16(left, right), _mm256_set1_epi16(8));
    let of = |column: __m256i| {
        // a shift right by 4 and one left by 8
        let value = _mm256_slli_epi16::<4>(_mm256_add_epi16(sum, _mm256_add_epi16(column, column)));
        _mm256_and_si256(value, _mm256_set1_epi16(0xFF00_u16.cast_signed()))
    };
    let (even, odd) = (of(left), of(right));
    [_mm256_unpacklo_epi16(even, odd), _mm256_unpackhi_epi16(even, odd)]
}

/// The channels of 16 pixels whose samples are in the upper bytes, still to be packed with saturation.
#[inline]
#[target_feature(enable = "avx2")]
fn to_rgb(y: __m256i, u: __m256i, v: __m256i) -> [__m256i; 3] {
    let times = |samples: __m256i, factor: u16| _mm256_mulhi_epu16(samples, _mm256_set1_epi16(factor.cast_signed()));
    let y = times(y, 19077);
    let r = _mm256_add_epi16(_mm256_sub_epi16(y, _mm256_set1_epi16(14234)), times(v, 26149));
    let g = _mm256_sub_epi16(
        _mm256_add_epi16(y, _mm256_set1_epi16(8708)),
        _mm256_add_epi16(times(u, 6419), times(v, 13320)),
    );
    // this sum does not fit the signed lanes
    let b = _mm256_subs_epu16(_mm256_adds_epu16(times(u, 33050), y), _mm256_set1_epi16(17685));
    [
        _mm256_srai_epi16::<6>(r),
        _mm256_srai_epi16::<6>(g),
        _mm256_srli_epi16::<6>(b),
    ]
}
