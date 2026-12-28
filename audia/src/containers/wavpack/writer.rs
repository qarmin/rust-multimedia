//! Writes packets of `WavPack` one after the other.

use alloc::vec::Vec;

use crate::{codecs::wavpack::rewrite, error::Result, output::Output};

pub(crate) struct WavPackWriter<'w> {
    pub(crate) out: Output<'w>,
    /// The first packet and its place, because only it tells the length of the sound.
    first: Option<(u64, Vec<u8>)>,
    /// Of one channel.
    samples: u64,
}

impl<'w> WavPackWriter<'w> {
    pub(crate) const fn new(out: Output<'w>) -> Self {
        Self {
            out,
            first: None,
            samples: 0,
        }
    }

    pub(crate) fn write_packet(&mut self, mut packet: Vec<u8>, samples: u32) -> Result<()> {
        rewrite::set_index(&mut packet, self.samples);
        self.samples += u64::from(samples);
        if self.first.is_some() {
            return self.out.write(&packet);
        }
        let place = self.out.position()?;
        self.out.write(&packet)?;
        self.first = Some((place, packet));
        Ok(())
    }

    /// Writes the length into the first packet.
    pub(crate) fn finish(&mut self) -> Result<()> {
        if let Some((place, mut first)) = self.first.take() {
            rewrite::set_total(&mut first, self.samples);
            self.out.overwrite(place, &first)?;
        }
        Ok(())
    }
}
