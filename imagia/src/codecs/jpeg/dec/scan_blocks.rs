//! What the scans of a file that is read into a coefficient buffer do to one block: `jdphuff.c` for progressive ones, `jdhuff.c` for sequential ones.

use alloc::sync::Arc;

use super::{
    MAX_COMPS_IN_SCAN, band_mask, corrupt,
    entropy::{Bits, END_OF_BLOCK, Huffman, Window, decode_block},
    zz,
};
use crate::{Result, prelude::*};

/// What one block of a scan does to the coefficient buffer.
pub(super) trait ScanBlocks {
    /// `k`: the component's position in the scan.
    fn block(&mut self, bits: &mut Bits<'_>, block: &mut [i16; 64], ac_nonzero: &mut u64, k: usize) -> Result<()>;
    fn restart(&mut self);
}

pub(super) struct SequentialBlocks {
    pub(super) dc: Vec<Arc<Huffman>>,
    pub(super) ac: Vec<Arc<Huffman>>,
    pub(super) preds: [i32; MAX_COMPS_IN_SCAN],
}

impl ScanBlocks for SequentialBlocks {
    #[inline(always)]
    fn block(&mut self, bits: &mut Bits<'_>, block: &mut [i16; 64], _: &mut u64, k: usize) -> Result<()> {
        self.preds[k] = decode_block(bits, &self.dc[k], &self.ac[k], self.preds[k], block)?.0;
        Ok(())
    }

    fn restart(&mut self) {
        self.preds = [0; MAX_COMPS_IN_SCAN];
    }
}

pub(super) struct DcFirst {
    pub(super) dc: Vec<Arc<Huffman>>,
    pub(super) preds: [i32; MAX_COMPS_IN_SCAN],
    pub(super) al: u32,
}

impl ScanBlocks for DcFirst {
    #[inline(always)]
    fn block(&mut self, bits: &mut Bits<'_>, block: &mut [i16; 64], _: &mut u64, k: usize) -> Result<()> {
        let s = u32::from(bits.symbol(&self.dc[k])?);
        if s > 16 {
            return Err(corrupt("DC category above 16"));
        }
        self.preds[k] = self.preds[k].wrapping_add(bits.receive(s));
        block[0] = (self.preds[k] << self.al) as i16;
        Ok(())
    }

    fn restart(&mut self) {
        self.preds = [0; MAX_COMPS_IN_SCAN];
    }
}

pub(super) struct DcRefine {
    pub(super) p1: i16,
}

impl ScanBlocks for DcRefine {
    #[inline(always)]
    fn block(&mut self, bits: &mut Bits<'_>, block: &mut [i16; 64], _: &mut u64, _: usize) -> Result<()> {
        if bits.bit() {
            block[0] |= self.p1;
        }
        Ok(())
    }

    fn restart(&mut self) {}
}

pub(super) struct AcFirst {
    pub(super) ac: Huffman,
    pub(super) ss: usize,
    pub(super) se: usize,
    pub(super) al: u32,
    pub(super) eobrun: u32,
}

impl AcFirst {
    #[inline(always)]
    fn coefficients(
        &mut self,
        bits: &mut Bits<'_>,
        window: &mut Window,
        block: &mut [i16; 64],
        nonzero: &mut u64,
    ) -> Result<()> {
        let mut k = self.ss;
        while k <= self.se {
            *window = bits.ready(*window);
            let entry = window.entry(&self.ac);
            if entry.bits() > 0 {
                window.consume(entry.bits());
                if entry.advance() == END_OF_BLOCK {
                    break;
                }
                // ZRL stores its zero at a position that is still zero.
                k += entry.advance();
                let v = (i32::from(entry.value()) << self.al) as i16;
                block[zz(k - 1)] = v;
                *nonzero |= u64::from(v != 0) << zz(k - 1);
                continue;
            }
            let symbol = window.symbol(&self.ac)?;
            let (r, s) = (u32::from(symbol >> 4), u32::from(symbol & 15));
            if s != 0 {
                k += r as usize;
                let v = (window.receive(s) << self.al) as i16;
                block[zz(k)] = v;
                *nonzero |= u64::from(v != 0) << zz(k);
                k += 1;
            } else if r == 15 {
                k += 16;
            } else {
                self.eobrun = (1 << r) - 1;
                if r > 0 {
                    self.eobrun += window.bits(r);
                }
                break;
            }
        }
        if bits.strict && k > self.se + 1 {
            return Err(corrupt("coefficient outside of its scan"));
        }
        Ok(())
    }
}

impl ScanBlocks for AcFirst {
    #[inline(always)]
    fn block(&mut self, bits: &mut Bits<'_>, block: &mut [i16; 64], nonzero: &mut u64, _: usize) -> Result<()> {
        if self.eobrun > 0 {
            self.eobrun -= 1;
            return Ok(());
        }
        let mut window = bits.window;
        let step = self.coefficients(bits, &mut window, block, nonzero);
        bits.window = window;
        step
    }

    fn restart(&mut self) {
        self.eobrun = 0;
    }
}

pub(super) struct AcRefine {
    pub(super) ac: Huffman,
    pub(super) ss: usize,
    pub(super) se: usize,
    pub(super) p1: i16,
    pub(super) eobrun: u32,
}

impl AcRefine {
    /// A correction bit for each already non-zero coefficient in `mask`, in order: 1 grows its magnitude by `p1`. Without branches, since the bits are as good as random.
    #[inline(always)]
    fn correct_all(&self, bits: &mut Bits<'_>, window: &mut Window, block: &mut [i16; 64], mut mask: u64) {
        while mask != 0 {
            *window = bits.ready(*window);
            let mut left = window.count;
            let mut corrections = window.acc;
            while mask != 0 && left > 0 {
                let coef = &mut block[mask.trailing_zeros() as usize & 63];
                let set = (corrections >> 63) as i16 & i16::from(*coef & self.p1 == 0);
                let sign = *coef >> 15;
                *coef = coef.wrapping_add(((self.p1 ^ sign) - sign) & -set);
                corrections <<= 1;
                left -= 1;
                mask &= mask - 1;
            }
            *window = Window {
                acc: corrections,
                count: left,
            };
        }
    }

    #[inline(always)]
    fn coefficients(
        &mut self,
        bits: &mut Bits<'_>,
        window: &mut Window,
        block: &mut [i16; 64],
        ac_nonzero: &mut u64,
    ) -> Result<()> {
        let se = self.se;
        let mut k = self.ss;
        // Positions are only refined or newly set behind `k`, so the mask stays right for everything ahead.
        let nonzero = *ac_nonzero;
        if self.eobrun == 0 {
            while k <= se {
                *window = bits.ready(*window);
                let symbol = window.symbol(&self.ac)?;
                let (r, s) = (symbol >> 4, symbol & 15);
                let mut value = 0;
                if s != 0 {
                    value = if window.bits(1) != 0 { self.p1 } else { -self.p1 };
                } else if r != 15 {
                    self.eobrun = 1 << r;
                    if r > 0 {
                        self.eobrun += window.bits(u32::from(r));
                    }
                    break;
                }
                // Stop at the (r + 1)-th zero coefficient, refining the non-zero ones on the way.
                let mut zeros = !nonzero & band_mask(k, se);
                for _ in 0..r {
                    zeros &= zeros.wrapping_sub(1);
                }
                if bits.strict && (zeros == 0 || s > 1) {
                    return Err(corrupt("coefficient outside of its scan"));
                }
                let target = if zeros == 0 {
                    se + 1
                } else {
                    zeros.trailing_zeros() as usize
                };
                self.correct_all(bits, window, block, nonzero & band_mask(k, target.min(se)));
                k = target;
                if value != 0 {
                    block[zz(k)] = value;
                    *ac_nonzero |= 1 << zz(k);
                }
                k += 1;
            }
        }
        if self.eobrun > 0 {
            self.correct_all(bits, window, block, nonzero & band_mask(k, se));
            self.eobrun -= 1;
        }
        Ok(())
    }
}

impl ScanBlocks for AcRefine {
    #[inline(always)]
    fn block(&mut self, bits: &mut Bits<'_>, block: &mut [i16; 64], ac_nonzero: &mut u64, _: usize) -> Result<()> {
        let mut window = bits.window;
        let step = self.coefficients(bits, &mut window, block, ac_nonzero);
        bits.window = window;
        step
    }

    fn restart(&mut self) {
        self.eobrun = 0;
    }
}
