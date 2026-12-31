//! Flash Video (Adobe Flash Video File Format Specification 10.1, annex E) with the codecs that Enhanced RTMP adds.

mod mend;
mod tag;
mod tracks;
mod walk;
#[cfg(feature = "rewrite")]
mod writer;

use std::{
    borrow::Cow,
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

use mend::Seen;
use tag::{Body, Content, SCRIPT, TAIL, Tag};

use super::{Demuxer, StatedLength, avc_record};
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet, VideoCodec},
    reader::ByteReader,
};

const SIGNATURE: &[u8] = b"FLV\x01";
const FILE_HEADER: usize = 9;
/// How far from the start tracks are looked for.
const PROBE_TAGS: usize = 500;

/// Configurations of the video tracks, and whether the next packet has to announce them.
type Configs<'a> = BTreeMap<u32, (&'a [u8], bool)>;

/// Times across files put behind one another, each of which starts from zero.
#[derive(Debug, Clone, Copy, Default)]
struct Clock {
    /// Added to the times of the file being read.
    offset: i64,
    latest: i64,
    /// Between the last two tags with different times.
    step: i64,
}

impl Clock {
    fn start_file(&mut self) {
        self.offset = self.latest + self.step;
    }

    fn time(&mut self, tag: i64) -> i64 {
        let time = tag + self.offset;
        if time > self.latest {
            self.step = time - self.latest;
            self.latest = time;
        }
        time
    }
}

#[derive(Debug, Clone)]
pub struct FlvDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    /// Length in the description of the file, `None` when it is zero.
    stated: Option<Duration>,
    first_tag: usize,
    position: usize,
    clock: Clock,
    seen: Seen,
    /// The size behind the last tag was right.
    is_confirmed: bool,
    /// A tag with a wrong header, which was reported.
    mended: Option<Tag>,
    configs: Configs<'a>,
    /// Damage that was corrected and has nothing to do with a packet.
    errors: Vec<Error>,
    /// Configurations that others took the place of.
    replaced: BTreeMap<u32, Vec<u8>>,
    /// What the tag read last holds for tracks whose turn has not come.
    waiting: VecDeque<(Tag, Body)>,
    /// Encryption was reported.
    is_refused: bool,
    /// The first byte of the tags of a track, which tells its sound.
    #[cfg(feature = "convert")]
    sound_marks: BTreeMap<u32, u8>,
    /// Header of the packet read last.
    #[cfg(feature = "rewrite")]
    last_header: Cow<'a, [u8]>,
}

impl<'a> FlvDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mut header = ByteReader::new(data, 0, "FLV header");
        header.skip(FILE_HEADER - size_of::<u32>())?;
        let first_tag = (header.u32_be()? as usize).saturating_add(TAIL);
        // no version of the format has a longer header
        let usual = FILE_HEADER + TAIL;
        let is_wrong = first_tag != usual && Tag::parse(data, usual).is_some_and(|tag| tag.is_confirmed(data));
        let mut demuxer = Self::with_first_tag(data, if is_wrong { usual } else { first_tag }, limits, cancel)?;
        if is_wrong {
            demuxer.errors.push(Error::Malformed {
                what: "size of the FLV header",
                offset: 0,
            });
        }
        Ok(demuxer)
    }

    /// Searches for tags in a file that does not begin with its header.
    #[cfg(feature = "repair")]
    pub(crate) fn recover(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Self> {
        /// That many in a row are no accident.
        const TAGS: usize = 4;
        let next = |start: usize| {
            let tag = Tag::parse(data, start).filter(|tag| tag.is_confirmed(data))?;
            Some(tag.end() + TAIL)
        };
        let is_row = |start: usize| {
            std::iter::successors(Some(start), |&start| next(start))
                .nth(TAGS)
                .is_some()
        };
        let first_tag = crate::search::first_place(0..data.len(), cancel, is_row)?;
        Self::with_first_tag(data, first_tag, limits, cancel).ok()
    }

    /// The settings of a codec are missing without which nobody can read the track.
    #[cfg(feature = "repair")]
    pub(crate) fn is_undescribed(track: &crate::media::Track) -> bool {
        use crate::media::{AudioCodec, TrackKind};
        let needs_settings = match &track.kind {
            TrackKind::Video(video) => matches!(video.codec, VideoCodec::H264 | VideoCodec::Hevc),
            TrackKind::Audio { codec, .. } => *codec == AudioCodec::Aac,
            TrackKind::Other => false,
        };
        needs_settings && track.codec_config.is_empty()
    }

    #[cfg(all(
        feature = "repair",
        feature = "mp4",
        feature = "sound",
        any(feature = "h264", feature = "hevc")
    ))]
    pub(crate) fn describe(&mut self, description: super::undescribed::Description) {
        if let Some(track) = self.info.tracks.iter_mut().find(|track| track.id == description.track) {
            track.kind = description.kind;
            let damaged = std::mem::replace(&mut track.codec_config, description.config);
            self.replaced.insert(track.id, damaged);
        }
    }

    fn with_first_tag(data: &'a [u8], first_tag: usize, limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mut demuxer = Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            stated: None,
            first_tag,
            position: first_tag,
            clock: Clock::default(),
            seen: Seen::default(),
            is_confirmed: false,
            mended: None,
            configs: Configs::new(),
            errors: Vec::new(),
            replaced: BTreeMap::new(),
            waiting: VecDeque::new(),
            is_refused: false,
            #[cfg(feature = "convert")]
            sound_marks: BTreeMap::new(),
            #[cfg(feature = "rewrite")]
            last_header: Cow::Borrowed(&[]),
        };
        demuxer.find_tracks();
        demuxer.correct_settings();
        if demuxer.info.tracks.is_empty() {
            return Err(Error::Malformed {
                what: "FLV without video and sound",
                offset: 0,
            });
        }
        demuxer.rewind();
        Ok(demuxer)
    }

    /// Puts a wrong byte in the settings of H.264 right.
    fn correct_settings(&mut self) {
        for track in &mut self.info.tracks {
            if track.video().is_none_or(|video| video.codec != VideoCodec::H264) {
                continue;
            }
            if let Some((at, value)) = avc_record::wrong_byte(&track.codec_config) {
                self.replaced.insert(track.id, track.codec_config.clone());
                track.codec_config.splice(at..=at, [value]);
                self.errors.push(Error::Malformed {
                    what: "settings of H.264 in an FLV file",
                    offset: self.first_tag as u64,
                });
            }
        }
    }

    /// Lets what a tag holds wait for its turn.
    fn open_tag(&mut self, tag: Tag) -> Result<()> {
        let offset = tag.body() as u64;
        if tag.is_encrypted {
            return if std::mem::replace(&mut self.is_refused, true) {
                Ok(())
            } else {
                Err(Error::Unsupported("encrypted FLV".to_owned()))
            };
        }
        let data = &*self.body(tag);
        // empty tags mark pauses
        if tag.kind == SCRIPT || data.is_empty() {
            return Ok(());
        }
        let bodies = Body::all(tag, data).ok_or(Error::Malformed {
            what: "header of an FLV tag",
            offset,
        })?;
        self.waiting.extend(bodies.into_iter().map(|body| (tag, body)));
        Ok(())
    }

    /// The packet that a tag holds for a track, `None` when there is none.
    fn packet(&mut self, tag: Tag, body: Body) -> Result<Option<Packet<'a>>> {
        let data = self.data.get(tag.body()..tag.end()).unwrap_or_default();
        let payload = body.payload(data);
        if payload.len() as u64 > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "packet size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        let track = body.track();
        let composition = match body.content {
            Content::Nothing => return Ok(None),
            Content::Config => {
                let known = self.configs.get(&track).map(|(config, _)| *config);
                let is_replaced = self.replaced.get(&track).is_some_and(|damaged| damaged == payload);
                if known != Some(payload) && !payload.is_empty() && !is_replaced {
                    self.configs.insert(track, (payload, true));
                }
                return Ok(None);
            }
            Content::Frame { composition } => composition,
        };
        if payload.is_empty() {
            return Ok(None);
        }
        #[cfg(feature = "rewrite")]
        {
            self.last_header = match self.body(tag) {
                Cow::Borrowed(data) => body.header(data),
                Cow::Owned(data) => Cow::Owned(body.header(&data).into_owned()),
            };
        }
        let config = self.configs.get_mut(&track);
        let new_config = config.and_then(|(config, is_new)| std::mem::take(is_new).then(|| config.to_vec()));
        Ok(Some(Packet {
            track,
            offset: (tag.body() + body.start) as u64,
            pts: Some(tag.time + i64::from(composition)),
            dts: Some(tag.time),
            key: body.is_key,
            new_config,
            data: Cow::Borrowed(payload),
        }))
    }
}

impl<'a> Demuxer<'a> for FlvDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    /// Players take a length that is missing or zero from the last tag.
    fn stated_length(&self) -> StatedLength {
        self.stated.map_or(StatedLength::Unneeded, StatedLength::Expected)
    }

    fn structure_errors(&self) -> &[Error] {
        &self.errors
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        loop {
            while let Some((tag, body)) = self.waiting.pop_front() {
                // a track that starts late was not announced
                if let Some(packet) = self.packet(tag, body)?
                    && self.info.tracks.iter().any(|track| track.id == packet.track)
                {
                    return Ok(Some(packet));
                }
            }
            self.cancel.check()?;
            let Some(tag) = self.next_tag()? else { return Ok(None) };
            self.open_tag(tag)?;
        }
    }

    fn rewind(&mut self) {
        self.position = self.first_tag;
        self.clock = Clock::default();
        self.forget_tags();
        self.is_refused = false;
        self.waiting.clear();
        self.configs.clear();
        // the configuration a track starts with is no news
        for _ in 0..PROBE_TAGS {
            let tag = match self.next_tag() {
                Ok(Some(tag)) => tag,
                Ok(None) => break,
                Err(_) => continue,
            };
            let data = &*self.body(tag);
            for body in Body::all(tag, data).unwrap_or_default() {
                let config = body.payload(self.data.get(tag.body()..tag.end()).unwrap_or_default());
                let mut tracks = self.info.tracks.iter();
                if body.content == Content::Config
                    && tracks.any(|track| track.id == body.track() && track.codec_config == config)
                {
                    self.configs.insert(body.track(), (config, false));
                }
            }
        }
        self.position = self.first_tag;
        self.clock = Clock::default();
        self.forget_tags();
    }

    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let mut target = None;
        let first = self.configs.clone();
        let mut configs = first.clone();
        let mut start = (self.position, self.clock);
        loop {
            self.cancel.check()?;
            // a tag with several packets is read again as a whole
            if self.waiting.is_empty() {
                configs = self.configs.clone();
                start = (self.position, self.clock);
            }
            match self.next_packet() {
                Ok(Some(packet)) if packet.track != track => {}
                Ok(Some(packet)) => {
                    if packet.key && (target.is_none() || packet.pts.is_some_and(|found| found <= pts)) {
                        target = Some((start, configs.clone()));
                    }
                    if packet.dts.is_some_and(|found| found > pts) {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => {}
            }
        }
        let (position, configs) = target.unwrap_or_else(|| ((self.first_tag, Clock::default()), first.clone()));
        self.waiting.clear();
        self.forget_tags();
        (self.position, self.clock) = position;
        if self.position != self.first_tag {
            self.seen = Seen::behind_settings();
        }
        self.configs = configs;
        // a decoder that starts here has not seen changes before this place
        for (id, (config, is_new)) in &mut self.configs {
            *is_new |= first.get(id).is_none_or(|(start, _)| start != config);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        tag::{AUDIO, TAG_HEADER, VIDEO},
        *,
    };

    fn tag(kind: u8, time: u8, body: &[u8]) -> Vec<u8> {
        let mut bytes = vec![kind, 0, 0, body.len() as u8, 0, 0, time, 0, 0, 0, 0];
        bytes.extend_from_slice(body);
        bytes.extend(((TAG_HEADER + body.len()) as u32).to_be_bytes());
        bytes
    }

    fn file(tags: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = b"FLV\x01\x05\0\0\0\x09\0\0\0\0".to_vec();
        bytes.extend(tags.concat());
        bytes
    }

    #[test]
    fn times_and_changed_settings() {
        let data = file(&[
            tag(VIDEO, 0, &[0x17, 0, 0, 0, 0, 1, 2]),
            tag(VIDEO, 0, &[0x17, 1, 0, 0, 80, 9]),
            tag(AUDIO, 5, &[0xAF, 1, 7]),
            tag(VIDEO, 40, &[0x27, 1, 0xFF, 0xFF, 0xFE, 8]),
            tag(VIDEO, 80, &[0x17, 0, 0, 0, 0, 3]),
            tag(VIDEO, 80, &[0x90 | 3, b'a', b'v', b'c', b'1', 6]),
        ]);
        let mut demuxer = FlvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
        assert_eq!(demuxer.info().tracks[0].codec_config, [1, 2]);
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            packets.push((packet.pts, packet.key, packet.data[0], packet.new_config));
        }
        let expected = [
            (Some(80), true, 9, None),
            (Some(5), true, 7, None),
            (Some(38), false, 8, None),
            (Some(80), true, 6, Some(vec![3])),
        ];
        assert_eq!(packets, expected);
    }

    #[test]
    fn records_of_live_streams_start_late() {
        const HIGHEST_BYTE: usize = 7;
        let mut tags = [tag(VIDEO, 0, &[0x12, 1]), tag(AUDIO, 5, &[0x2F, 7])];
        for tag in &mut tags {
            // the highest byte of the time, about four hours and a half
            tag[HIGHEST_BYTE] = 1;
        }
        let settings = tag(VIDEO, 0, &[0x17, 0, 0, 0, 0, 1, 2]);
        let data = file(&[&[settings], &tags[..]].concat());
        let mut demuxer = FlvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
        assert_eq!(demuxer.info().tracks.len(), 2);
        assert_eq!(demuxer.info().duration, Some(std::time::Duration::from_millis(5)));
        assert_eq!(demuxer.next_packet().unwrap().unwrap().pts, Some(1 << 24));
    }

    #[test]
    fn a_second_file_goes_on_with_the_times_of_the_first() {
        let one = file(&[tag(VIDEO, 0, &[0x12, 1]), tag(VIDEO, 40, &[0x22, 2])]);
        let data = [one.clone(), one].concat();
        let mut demuxer = FlvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
        let rest = |demuxer: &mut FlvDemuxer<'_>| {
            let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
            packets.map(|packet| packet.pts.unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(rest(&mut demuxer), [0, 40, 80, 120]);
        demuxer.seek(VIDEO.into(), 100).unwrap();
        assert_eq!(rest(&mut demuxer), [80, 120]);
    }

    #[test]
    fn a_foreign_tag_may_only_end_the_file() {
        const OF_REAL: u8 = 0xFA;
        const ONE_WRONG_BIT: u8 = VIDEO ^ 0x40;
        let check = |kinds: [u8; 2]| {
            let [second, third] = kinds.map(|kind| tag(kind, 40, &[0x22, 2]));
            let data = file(&[tag(VIDEO, 0, &[0x12, 1]), second, third]);
            let mut demuxer = FlvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
            while let Some(_packet) = demuxer.next_packet()? {}
            Ok::<_, Error>(())
        };
        check([VIDEO, OF_REAL]).unwrap();
        check([OF_REAL, VIDEO]).unwrap_err();
        check([VIDEO, ONE_WRONG_BIT]).unwrap_err();
    }

    #[test]
    fn healthy_tags_that_look_unusual_stay_as_they_are() {
        let old = |time, content: &[u8]| tag(AUDIO, time, &[&[0xAF, 1], content].concat());
        let new = |time| tag(AUDIO, time, b"\x95\x01mp4a\x01\x01\x4C\x9A\xD9\x89");
        let settings = tag(AUDIO, 0, &[0xAF, 0, 0x13, 0x88]);
        // two tracks, the names of whose codecs are written in different ways
        let tracks = [
            settings.clone(),
            old(0, &[1; 20]),
            new(0),
            old(46, &[1; 20]),
            new(46),
            old(92, &[1; 20]),
        ];
        // a silent first frame that could be settings as well
        let silence = [
            settings.clone(),
            old(0, &[0x12, 0x10]),
            old(23, &[1; 20]),
            old(46, &[1; 20]),
        ];
        // settings that are repeated in a longer room
        let room = tag(AUDIO, 46, &[&[0xAF, 0, 0x11, 0x94][..], &[0; 28]].concat());
        let repeated = [settings, old(0, &[1; 20]), old(23, &[1; 20]), room, old(46, &[1; 20])];
        for (tags, packets) in [(&tracks[..], 5), (&silence, 3), (&repeated, 3)] {
            let data = file(tags);
            let mut demuxer = FlvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
            let mut count = 0;
            while demuxer.next_packet().unwrap().is_some() {
                count += 1;
            }
            assert_eq!((count, demuxer.structure_errors().len()), (packets, 0));
        }
    }

    #[test]
    fn goes_on_behind_a_damaged_tag() {
        let mut data = file(&[
            tag(VIDEO, 0, &[0x12, 1]),
            tag(VIDEO, 40, &[0x22, 2]),
            tag(VIDEO, 80, &[0x22, 3]),
        ]);
        let second = data.len() - 2 * (TAG_HEADER + 2 + TAIL);
        let mut read = |place: usize, left: &[u8]| {
            data[place] = 0xFF;
            let mut demuxer = FlvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
            assert_eq!(demuxer.next_packet().unwrap().unwrap().data[0], 1);
            assert!(matches!(demuxer.next_packet(), Err(Error::Malformed { .. })));
            for &content in left {
                assert_eq!(demuxer.next_packet().unwrap().unwrap().data[0], content);
            }
            assert_eq!(demuxer.next_packet().unwrap(), None);
        };
        // the size behind the tag still tells where it was
        read(second + 2, &[2, 3]);
        read(second + TAG_HEADER + 2, &[3]);
    }
}
