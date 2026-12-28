//! Layer III.

mod bands;
mod hybrid;
mod scale;
mod side_info;
mod spectrum;
mod stereo;

use alloc::vec::Vec;

use self::{
    bands::{Blocks, LINES},
    hybrid::Overlap,
    scale::Scalefactors,
    side_info::{Granule, SideInfo, Window},
    spectrum::Spectrum,
    stereo::Positions,
};
use super::{
    Fault,
    header::{ChannelMode, FrameHeader, Version},
    synthesis::{SILENT_BANDS, Synthesis},
};
use crate::bits::BitReader;

/// Most bytes that a frame can take from the ones in front of it.
pub(crate) const MAX_BACK: usize = 511;
const INTENSITY: u8 = 1;
const MIDDLE_AND_SIDE: u8 = 2;

/// What one channel keeps from granule to granule.
#[derive(Debug, Clone, Default)]
struct Channel {
    scalefactors: Scalefactors,
    overlap: Overlap,
}

#[derive(Debug, Default)]
pub(super) struct Layer3 {
    channels: [Channel; 2],
    /// The end of the sound of earlier frames, then the sound of this one, without headers.
    reservoir: Vec<u8>,
    /// Sound of the frames before the first one is missing, which is no damage.
    is_joining: bool,
}

/// Whether there was sound to decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    Sound,
    /// The frame belongs to sound in front of the place where decoding began.
    Nothing,
}

impl Layer3 {
    pub(super) fn reset(&mut self) {
        self.channels
            .iter_mut()
            .for_each(|channel| channel.overlap = Overlap::default());
        self.reservoir.clear();
        self.is_joining = true;
    }

    /// Decodes a frame whose side information starts `body`. In place of what cannot be decoded, the sound of the frame before fades out, as if this one were silent. Without `filters` the frame is only read.
    pub(super) fn decode(
        &mut self,
        header: FrameHeader,
        body: &[u8],
        mut filters: Option<&mut [Synthesis; 2]>,
        out: &mut [&mut [f32]],
    ) -> Result<(), Fault> {
        let mut granules = 0;
        let result = self.decode_granules(header, body, filters.as_deref_mut(), out, &mut granules);
        if let Some(filters) = filters.filter(|_| result != Ok(Heard::Sound)) {
            let silence = [0.0; LINES];
            for ((state, filter), out) in self.channels.iter_mut().zip(filters).zip(out) {
                for out in out.as_chunks_mut::<LINES>().0.iter_mut().skip(granules) {
                    let mut bands = SILENT_BANDS;
                    hybrid::transform(&silence, 0, (Window::Normal, false), &mut state.overlap, &mut bands);
                    filter.run(&bands, out);
                }
            }
        }
        result.map(drop)
    }

    /// Counts the finished granules in `done`.
    fn decode_granules(
        &mut self,
        header: FrameHeader,
        body: &[u8],
        mut filters: Option<&mut [Synthesis; 2]>,
        out: &mut [&mut [f32]],
        done: &mut usize,
    ) -> Result<Heard, Fault> {
        let (side_info, sound) = body
            .split_at_checked(header.side_info_bytes())
            .ok_or("a frame is too short for its description")?;
        let kept = self.reservoir.len().min(MAX_BACK);
        self.reservoir.drain(..self.reservoir.len() - kept);
        self.reservoir.extend(sound);
        let info = SideInfo::parse(header, side_info)?;

        let is_joining = self.is_joining;
        let Some(start) = kept.checked_sub(info.back) else {
            if is_joining {
                return Ok(Heard::Nothing);
            }
            return Err("a frame needs sound of earlier frames that is not there");
        };
        self.is_joining = false;
        let data = self.reservoir.get(start..).unwrap_or_default();
        let mut position = 0;
        let granules = info.granules.iter().filter(|granule| granule[0].is_some());
        for granule in granules {
            let mut spectra = [[0.0; LINES]; 2];
            let mut used = [0; 2];
            let parts = granule.iter().flatten().zip(&mut self.channels);
            for (channel, (part, state)) in parts.enumerate() {
                let end = position + part.bits;
                let is_shared =
                    channel == 1 && matches!(header.mode, ChannelMode::Joint(joint) if joint & INTENSITY != 0);
                let (Some(spectrum), Some(used)) = (spectra.get_mut(channel), used.get_mut(channel)) else {
                    break;
                };
                *used = read_part(header, part, state, (data, position, end), is_shared, spectrum)?;
                position = end;
            }
            let Some(filters) = &mut filters else {
                continue;
            };
            join_stereo(header, granule, &self.channels, &mut spectra, &mut used);
            let parts = granule.iter().flatten().zip(&mut self.channels).zip(filters.iter_mut());
            for (((part, state), filter), ((spectrum, used), out)) in
                parts.zip(spectra.iter_mut().zip(used).zip(&mut *out))
            {
                let mut used = used;
                if part.blocks != Blocks::Long {
                    used = hybrid::reorder(spectrum, part.layout, used);
                }
                used = hybrid::reduce_aliases(spectrum, part.blocks, used);
                let mut bands = SILENT_BANDS;
                hybrid::transform(
                    spectrum,
                    used,
                    (part.window, part.is_mixed),
                    &mut state.overlap,
                    &mut bands,
                );
                if let Some(out) = out.as_chunks_mut::<LINES>().0.get_mut(*done) {
                    filter.run(&bands, out);
                }
            }
            *done += 1;
        }
        Ok(Heard::Sound)
    }
}

/// Reads the scalefactors and the spectrum of a channel from the bits `start..end`.
fn read_part(
    header: FrameHeader,
    part: &Granule,
    state: &mut Channel,
    (data, start, end): (&[u8], usize, usize),
    is_shared: bool,
    spectrum: &mut Spectrum,
) -> Result<usize, Fault> {
    if end > data.len() * 8 {
        return Err("a granule is longer than its frame");
    }
    if start == end && part.pairs == 0 {
        // Some encoders leave a length for scalefactors in the description of a channel that has nothing at all.
        let is_shared = is_shared && header.version != Version::Mpeg1;
        state
            .scalefactors
            .read(&mut BitReader::new(&[]), header, part, is_shared);
        return Ok(0);
    }
    let first_byte = start / 8;
    let mut reader = BitReader::new(data.get(first_byte..).unwrap_or_default());
    reader.bits((start % 8) as u32);
    let end = end - first_byte * 8;
    state
        .scalefactors
        .read(&mut reader, header, part, is_shared && header.version != Version::Mpeg1);
    if reader.position() > end {
        return Err("the scalefactors are longer than their granule");
    }
    let gains = state.scalefactors.gains(part);
    spectrum::read(&mut reader, end, part, &gains, spectrum)
}

fn join_stereo(
    header: FrameHeader,
    granule: &[Option<Granule>; 2],
    channels: &[Channel; 2],
    spectra: &mut [Spectrum; 2],
    used: &mut [usize; 2],
) {
    let (ChannelMode::Joint(joint), [_, Some(second)]) = (header.mode, granule) else {
        return;
    };
    let has_middle_and_side = joint & MIDDLE_AND_SIDE != 0;
    let most = used[0].max(used[1]);
    if joint & INTENSITY != 0 {
        let positions = match header.version {
            Version::Mpeg1 => Positions::Mpeg1,
            Version::Mpeg2 | Version::Mpeg25 => Positions::Mpeg2 {
                has_large_steps: second.scalefactor_compression & 1 != 0,
            },
        };
        let bands = channels[1].scalefactors.positions;
        stereo::intensity(spectra, second.layout, bands, positions, has_middle_and_side);
    } else if has_middle_and_side {
        let [left, right] = spectra;
        let lines = ..most;
        stereo::middle_and_side(
            left.get_mut(lines).unwrap_or_default(),
            right.get_mut(lines).unwrap_or_default(),
        );
    } else {
        return;
    }
    *used = [most; 2];
}
