#[cfg(feature = "mp4")]
use crate::containers::mp4::{Remains, in_plain_form, writer::Description};
#[cfg(feature = "ogg")]
use crate::{codecs::vorbis::headers::split, containers::ogg::OggDemuxer, media::Codec};
#[cfg(feature = "wav")]
use crate::{containers::wav::remains, media::PcmLayout};
use crate::{
    containers::{self, ContainerFormat, DETECT_BYTES},
    control::Control,
    error::{Error, Result},
    input::Input,
    source::Source,
};

/// How the sound of a good MP4, WAV or Ogg with Vorbis is coded, for damaged ones that the same device or program wrote with the same settings.
#[derive(Debug, Clone)]
pub struct Reference(Kind);

#[derive(Debug, Clone)]
enum Kind {
    #[cfg(feature = "mp4")]
    Mp4(Box<OfMp4>),
    #[cfg(feature = "wav")]
    Wav(OfWav),
    /// The headers as they are joined for a track.
    #[cfg(feature = "ogg")]
    Vorbis(Vec<u8>),
}

#[cfg(feature = "mp4")]
#[derive(Debug, Clone)]
pub(super) struct OfMp4 {
    pub(super) track: crate::media::Track,
    pub(super) description: Description,
    /// Ticks in front of the first sample that is played.
    pub(super) start: i64,
}

#[cfg(feature = "wav")]
#[derive(Debug, Clone)]
pub(super) struct OfWav {
    /// The description as it stands in the file.
    pub(super) body: Vec<u8>,
    pub(super) layout: PcmLayout,
    pub(super) channels: u16,
    pub(super) sample_rate: u32,
}

impl Reference {
    /// Reads the description of the first track of sound.
    pub fn read(source: impl Source, control: &Control) -> Result<Self> {
        let mut input = Input::new(Box::new(source), control.clone());
        let start = containers::start_of(&mut input)?;
        match ContainerFormat::detect(input.up_to(start, DETECT_BYTES)?) {
            #[cfg(feature = "wav")]
            Some(ContainerFormat::Wav) => OfWav::read(&mut input, start).map(Kind::Wav),
            #[cfg(feature = "ogg")]
            Some(ContainerFormat::Ogg) => vorbis_of_ogg(input, start).map(Kind::Vorbis),
            #[cfg(feature = "mp4")]
            _ => OfMp4::read(input, start).map(|sound| Kind::Mp4(Box::new(sound))),
            #[cfg(not(feature = "mp4"))]
            _ => Err(Error::unsupported("a reference of this kind")),
        }
        .map(Self)
    }

    #[cfg(feature = "mp4")]
    #[cfg_attr(
        not(any(feature = "wav", feature = "ogg")),
        expect(clippy::unnecessary_wraps, reason = "there are no others in this build")
    )]
    pub(super) fn of_mp4(&self) -> Option<&OfMp4> {
        match &self.0 {
            Kind::Mp4(sound) => Some(sound),
            #[cfg(any(feature = "wav", feature = "ogg"))]
            _ => None,
        }
    }

    #[cfg(feature = "wav")]
    #[cfg_attr(
        not(any(feature = "mp4", feature = "ogg")),
        expect(clippy::unnecessary_wraps, reason = "there are no others in this build")
    )]
    pub(super) const fn of_wav(&self) -> Option<&OfWav> {
        match &self.0 {
            Kind::Wav(sound) => Some(sound),
            #[cfg(any(feature = "mp4", feature = "ogg"))]
            _ => None,
        }
    }

    /// The three headers.
    #[cfg(feature = "ogg")]
    pub(super) fn of_vorbis(&self) -> Option<[&[u8]; 3]> {
        match &self.0 {
            Kind::Vorbis(headers) => split(headers),
            #[cfg(any(feature = "mp4", feature = "wav"))]
            _ => None,
        }
    }
}

#[cfg(feature = "ogg")]
fn vorbis_of_ogg(input: Input<'_>, start: u64) -> Result<Vec<u8>> {
    let mut demuxer = OggDemuxer::open(input, start)?;
    let track = demuxer.outline(0)?.map(|outline| outline.track);
    let track = track.filter(|track| track.codec == Codec::Vorbis);
    let track = track.ok_or_else(|| Error::unsupported("a reference in Ogg without Vorbis"))?;
    Ok(track.codec_config)
}

#[cfg(feature = "mp4")]
impl OfMp4 {
    fn read(input: Input<'_>, start: u64) -> Result<Self> {
        let mut input = in_plain_form(input, start)?;
        let sound = Remains::read(&mut input, start)?.sounds.into_iter().next();
        let sound = sound.ok_or_else(|| Error::unsupported("a reference without a described track of sound"))?;
        let place = sound.entry_place.clone();
        let entry = input.take(
            place.start,
            (place.end - place.start) as usize,
            "the description of a codec",
        )?;
        let start = sound.edit.start;
        let track = sound.describe();
        Ok(Self {
            description: Description {
                entry,
                time_rate: track.time_base.denominator(),
            },
            track,
            start,
        })
    }
}

#[cfg(feature = "wav")]
impl OfWav {
    fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let unsupported = || Error::unsupported("a reference without a description of PCM");
        let found = remains::find_description(input, start)?.ok_or_else(unsupported)?;
        let body = found.body();
        Ok(Self {
            layout: found.layout.ok_or_else(unsupported)?,
            channels: found.channels,
            sample_rate: found.sample_rate,
            body: input.take(body.start, (body.end - body.start) as usize, "the format chunk")?,
        })
    }
}
