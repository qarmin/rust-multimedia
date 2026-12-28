//! Closed captions of television as text with times. They lie in the pictures of H.264, HEVC, MPEG-2 and AV1 (ATSC A/53,
//! part 4); read are those of the older kind (CEA-608), which programs carry next to the newer one.

mod characters;
mod screen;

use screen::Screen;

use crate::{
    codecs::registered,
    containers,
    control::{Control, Stage, Unit},
    edit::Subtitle,
    error::{Error, Result},
    format::ContainerFormat,
    limits::Limits,
    seconds::as_duration,
    video_reader::display::{DisplayTimes, next_shown},
};

/// Which of the captions that a program can carry side by side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CaptionChannel {
    /// Those in the language of the program.
    #[default]
    First,
    Second,
    /// Often another language.
    Third,
    Fourth,
}

#[derive(Debug, Clone, Default)]
pub struct CaptionOptions {
    pub channel: CaptionChannel,
    pub limits: Limits,
    pub control: Control,
}

impl CaptionChannel {
    /// `cc_type` of the field of the picture that carries it.
    const fn field(self) -> u8 {
        match self {
            Self::First | Self::Second => 0,
            Self::Third | Self::Fourth => 1,
        }
    }

    const fn is_second_of_field(self) -> bool {
        matches!(self, Self::Second | Self::Fourth)
    }
}

/// The captions of the first video, none when it has a place for them but no text. Every packet is read, but nothing is
/// decoded.
pub fn captions(data: &[u8], options: &CaptionOptions) -> Result<Vec<Subtitle>> {
    let control = &options.control;
    let mut demuxer = containers::open(data, options.limits, control.flag())?;
    let mut tracks = demuxer.info().tracks.iter();
    let track = tracks.find(|track| track.video().is_some()).cloned();
    let track = track.ok_or_else(|| Error::Unsupported("captions of a file without video".to_owned()))?;
    let codec = track.video().map(|video| video.codec);
    let Some(codec) = codec.filter(|&codec| registered::is_told_by(codec)) else {
        return Err(Error::Unsupported("captions in this codec".to_owned()));
    };
    let meter = control.stage(Stage::Reading, Unit::Bytes, data.len() as u64, 1.0);
    let format = ContainerFormat::detect(data);
    let mut display = format.and_then(|format| DisplayTimes::for_programs(&track, format));
    let mut config = track.codec_config.clone();
    // pictures come in another order than they are shown
    let mut pictures: Vec<(i64, Vec<[u8; 2]>)> = Vec::new();
    let mut last = 0;
    let mut end = 0;
    let mut is_timed = false;
    loop {
        let packet = match next_shown(&mut *demuxer, track.id, &mut display, control.flag()) {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {
                meter.check()?;
                continue;
            }
        };
        meter.reach(packet.offset);
        meter.check()?;
        if let Some(new) = &packet.new_config {
            config.clone_from(new);
        }
        // without a time it is the second field of the picture before
        last = packet.pts.unwrap_or(last);
        is_timed |= packet.pts.is_some();
        end = end.max(last);
        let messages = registered::of_packet(codec, &config, &packet.data);
        let blocks = messages.iter().filter_map(registered::Message::captions);
        let pairs: Vec<_> = blocks
            .flat_map(|block| pairs_of(block, options.channel.field()))
            .collect();
        if !pairs.is_empty() {
            pictures.push((last, pairs));
        }
    }
    drop(meter);
    if !is_timed && !pictures.is_empty() {
        return Err(Error::Unsupported("captions of packets without times".to_owned()));
    }
    pictures.sort_by_key(|(time, _)| *time);
    let mut screen = Screen::new(options.channel.is_second_of_field());
    for (time, pairs) in &pictures {
        let seconds = track.time_base.seconds(*time);
        for &pair in pairs {
            screen.take(pair, seconds);
        }
    }
    control.finish();
    let shown = screen.finish(track.time_base.seconds(end));
    let captions = shown.into_iter().map(|shown| Subtitle {
        start: as_duration(shown.start),
        end: as_duration(shown.end),
        text: shown.text,
    });
    Ok(captions.filter(|caption| caption.start < caption.end).collect())
}

/// `cc_data` of ATSC A/53 part 4, section 6.2.3: the pairs of bytes for a field.
fn pairs_of(block: &[u8], field: u8) -> impl Iterator<Item = [u8; 2]> {
    const HAS_PAIRS: u8 = 1 << 6;
    const COUNT: u8 = 0x1F;
    const IS_VALID: u8 = 1 << 2;
    const KIND: u8 = 3;
    let (count, pairs) = match block {
        // a byte that means nothing stands in between
        [flags, _, pairs @ ..] if flags & HAS_PAIRS != 0 => (usize::from(flags & COUNT), pairs),
        _ => (0, &[][..]),
    };
    let pairs = pairs.as_chunks::<3>().0.iter().take(count);
    pairs
        .filter(move |[head, ..]| head & IS_VALID != 0 && head & KIND == field)
        .map(|&[_, first, second]| [first, second])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_are_chosen_by_their_field() {
        let block = [0x44, 0xFF, 0xFC, 1, 2, 0xFD, 3, 4, 0xF8, 5, 6, 0xFC, 7, 8, 0xFC, 9, 9];
        assert_eq!(pairs_of(&block, 0).collect::<Vec<_>>(), [[1, 2], [7, 8]]);
        assert_eq!(pairs_of(&block, 1).collect::<Vec<_>>(), [[3, 4]]);
        assert_eq!(pairs_of(&block[..7], 1).count(), 0);
        assert_eq!(pairs_of(&[0x04, 0xFF, 0xFC, 1, 2], 0).count(), 0);
        assert_eq!(pairs_of(&[], 0).count(), 0);
    }
}
