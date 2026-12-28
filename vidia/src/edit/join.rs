//! Files behind one another in a new one.

use std::{collections::BTreeSet, io::Write, path::PathBuf, time::Duration};

use super::{
    PartSink, Precision,
    plan::{Plan, Wanted},
    save,
    survey::Survey,
    write_part,
};
#[cfg(feature = "convert")]
use crate::containers::convert::Chapter;
use crate::{
    containers::rewrite::{self, BoxedRewrite, Changes, Choice, NewPacket, Part},
    control::Control,
    error::{Error, Result},
    format::ContainerFormat,
    limits::Limits,
    media::{Packet, TimeBase, Track, TrackKind},
    new_file::Existing,
    seconds::as_duration,
};

#[derive(Debug, Clone, Default)]
pub struct JoinOptions {
    pub limits: Limits,
    /// Of reading the files; writing gets its own.
    pub control: Control,
}

/// Files that were joined in mind only; nothing is copied before the new one is written.
#[derive(Debug, Clone)]
pub struct Joined<'a> {
    files: Vec<Member<'a>>,
    limits: Limits,
}

#[derive(Debug, Clone)]
struct Member<'a> {
    data: &'a [u8],
    plan: Plan,
    /// Seconds where it begins in the new file.
    start: f64,
}

/// A file whose packets are known, but not yet what lies behind it.
struct Read<'a> {
    data: &'a [u8],
    survey: Survey,
    is_continued: bool,
    begins_twice: bool,
}

/// Decides how files of the same container become one. They need the same tracks in the same order, with the same
/// settings of the codecs, as parts of one recording or the pieces of [`split`](super::split) have them. What the new
/// file says about itself and its tracks comes from the first one, but with the feature `convert` the chapters of MP4 and
/// Matroska are those of all files. Files of Ogg become the links of a chain, each with its own description.
pub fn join<'a>(files: &[&'a [u8]], options: &JoinOptions) -> Result<Joined<'a>> {
    let mut members: Vec<Member<'a>> = Vec::new();
    let mut before: Option<Read<'a>> = None;
    let mut first: Option<(ContainerFormat, Vec<Track>)> = None;
    let control = &options.control;
    let share = 1.0 / files.len().max(1) as f64;
    for &data in files {
        let mut demuxer = rewrite::open(data, options.limits, control.flag())?;
        rewrite::check_is_written(data)?;
        let format = ContainerFormat::detect(data).ok_or(Error::UnknownFormat)?;
        let tracks = demuxer.info().tracks.clone();
        if let Some((first_format, first_tracks)) = &first {
            let is_same = *first_format == format
                && first_tracks.len() >= tracks.len()
                && pairs(&tracks, first_tracks)
                    .is_some_and(|mut pairs| pairs.all(|(track, first)| go_together(format, first, track)));
            if !is_same {
                return Err(Error::Unsupported("joining files whose tracks differ".to_owned()));
            }
        }
        let survey = Survey::new(&mut demuxer, data.len(), &[], &control.part(share))?;
        survey.refuse_cuts(None)?;
        let mut read = Read {
            data,
            survey,
            is_continued: before.is_some(),
            begins_twice: false,
        };
        if let Some(before) = before.take() {
            read.begins_twice = before.ends_with_start_of(&read, options.limits, control)?;
            before.add_to(&mut members, read.begins_twice)?;
        }
        before = Some(read);
        first.get_or_insert((format, tracks));
    }
    if let Some(last) = before {
        last.add_to(&mut members, false)?;
    }
    control.finish();
    Ok(Joined {
        files: members,
        limits: options.limits,
    })
}

impl<'a> Read<'a> {
    fn add_to(self, members: &mut Vec<Member<'a>>, ends_twice: bool) -> Result<()> {
        let start = if self.is_continued {
            self.survey.late_start()
        } else {
            0.0
        };
        let wanted = Wanted {
            parts: &self.survey.visible(vec![start..f64::MAX]),
            precision: Precision::KeyPicture,
            is_continued: self.is_continued,
            begins_twice: self.begins_twice,
            ends_twice,
        };
        let plan = Plan::new(&self.survey, &wanted)?;
        let start = members.last().map_or(0.0, Member::end);
        members.push(Member {
            data: self.data,
            plan,
            start,
        });
        Ok(())
    }

    /// Pieces of one video that was cut at an open group both have its key picture: the first one needs it for the
    /// pictures shown before it.
    fn ends_with_start_of(&self, next: &Read<'_>, limits: Limits, control: &Control) -> Result<bool> {
        let (Some((own, pictures)), Some((others, first_pictures))) = (self.survey.main(), next.survey.main()) else {
            return Ok(false);
        };
        let is_shown = self.survey.shows_end();
        let Some(number) = pictures
            .open_end()
            .filter(|_| is_shown && first_pictures.can_lose_first())
        else {
            return Ok(false);
        };
        let key = packet_data(self.data, own.track.id, number, limits, control)?;
        let first = packet_data(next.data, others.track.id, 0, limits, control)?;
        // settings may have been put in front of it
        Ok(key.zip(first).is_some_and(|(key, first)| first.ends_with(&key)))
    }
}

/// The bytes of a packet, counted within its track.
fn packet_data(data: &[u8], track: u32, number: usize, limits: Limits, control: &Control) -> Result<Option<Vec<u8>>> {
    let mut demuxer = rewrite::open(data, limits, control.flag())?;
    let mut seen = 0;
    loop {
        control.check()?;
        match demuxer.next_packet() {
            Ok(Some(packet)) if packet.track == track => {
                if seen == number {
                    return Ok(Some(packet.data.to_vec()));
                }
                seen += 1;
            }
            Ok(None) => return Ok(None),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // of another track, or damaged, which the count of the survey leaves out as well
            Ok(Some(_)) | Err(_) => {}
        }
    }
}

/// Tracks of a file with those of the first one: by their places, or by their numbers in a stream that lists only
/// tracks of which it has packets.
fn pairs<'t>(tracks: &'t [Track], first: &'t [Track]) -> Option<impl Iterator<Item = (&'t Track, &'t Track)>> {
    let has_all = tracks.len() == first.len();
    let place = |index: usize, track: &Track| {
        if has_all {
            Some(index)
        } else {
            first.iter().position(|first| first.id == track.id)
        }
    };
    let places: Option<Vec<_>> = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| place(index, track))
        .collect();
    Some(
        tracks
            .iter()
            .zip(places?.into_iter().filter_map(|place| first.get(place))),
    )
}

fn go_together(format: ContainerFormat, first: &Track, track: &Track) -> bool {
    let same_kind = match (&first.kind, &track.kind) {
        (TrackKind::Video(one), TrackKind::Video(other)) => {
            (one.codec, one.width, one.height) == (other.codec, other.width, other.height)
        }
        (one, other) => one == other,
    };
    // there the settings are in the stream itself
    let has_settings_in_band = matches!(
        format,
        ContainerFormat::MpegTs | ContainerFormat::MpegPs | ContainerFormat::Ogg
    );
    same_kind && (has_settings_in_band || first.codec_config == track.codec_config)
}

/// Turns ticks of one track into those of another.
#[derive(Debug, Clone, Copy)]
struct Rescale {
    from: TimeBase,
    to: TimeBase,
}

impl Rescale {
    fn ticks(self, ticks: i64) -> i64 {
        if self.from == self.to {
            return ticks;
        }
        let up = i128::from(self.from.numerator) * i128::from(self.to.denominator);
        let down = (i128::from(self.from.denominator) * i128::from(self.to.numerator)).max(1);
        ((i128::from(ticks) * up + down / 2).div_euclid(down)) as i64
    }
}

impl<'a> Member<'a> {
    fn end(&self) -> f64 {
        self.start + self.plan.changes.duration().unwrap_or(0.0)
    }

    fn open(&self, limits: Limits, control: &Control) -> Result<BoxedRewrite<'a>> {
        rewrite::open(self.data, limits, control.flag())
    }
}

impl<'a> Joined<'a> {
    pub fn duration(&self) -> Duration {
        self.files.last().map_or(Duration::ZERO, |last| as_duration(last.end()))
    }

    /// When each of the files begins in the new one.
    pub fn starts(&self) -> Vec<Duration> {
        let starts = self.files.iter().map(|file| file.start);
        starts.map(as_duration).collect()
    }

    /// Writes the file under this name. When it fails or is stopped, nothing is left of it.
    pub fn save(&self, target: impl Into<PathBuf>, existing: Existing, control: &Control) -> Result<()> {
        let bytes = self.files.iter().map(|file| file.plan.bytes).sum();
        save(target.into(), existing, control, bytes, |sink| {
            self.write_parts(control, sink)
        })
    }

    pub fn write_to(&self, writer: &mut impl Write, control: &Control) -> Result<()> {
        self.write_parts(control, &mut |part| write_part(&part, writer))
    }

    /// Those of all files but the first one, which the writer copies from there.
    #[cfg(feature = "convert")]
    fn chapters_behind(&self, control: &Control) -> Result<Vec<Chapter>> {
        let format = self.files.first().and_then(|first| ContainerFormat::detect(first.data));
        if !matches!(format, Some(ContainerFormat::Mp4 | ContainerFormat::Matroska)) {
            return Ok(Vec::new());
        }
        let mut chapters = Vec::new();
        let mut of_first = 0;
        for (index, file) in self.files.iter().enumerate() {
            let story = file.open(self.limits, control)?.story();
            story.add_chapters(&mut chapters, &file.plan.changes, file.start);
            if index == 0 {
                of_first = chapters.len();
            }
        }
        Ok(chapters.split_off(of_first))
    }

    /// Every file as a link of a chain (RFC 3533, section 4).
    fn write_chain(&self, control: &Control, sink: &mut PartSink<'_>) -> Result<()> {
        let mut used = BTreeSet::new();
        for file in &self.files {
            let mut demuxer = file.open(self.limits, control)?;
            let mut chooser = file.plan.chooser();
            let choose = &mut |packet: &Packet<'_>| chooser.choose(packet);
            demuxer.rewrite_behind(&mut used, choose, &file.plan.changes, &mut |part| sink(part))?;
        }
        Ok(())
    }

    fn write_parts(&self, control: &Control, sink: &mut PartSink<'_>) -> Result<()> {
        let (Some(first), Some(last)) = (self.files.first(), self.files.last()) else {
            return Err(Error::Unsupported("joining no files".to_owned()));
        };
        if ContainerFormat::detect(first.data) == Some(ContainerFormat::Ogg) {
            return self.write_chain(control, sink);
        }
        let source = first.open(self.limits, control)?;
        let tracks = source.info().tracks.clone();
        let mut writer = source.writer(&Changes {
            parts: vec![Part {
                old: 0.0..last.end(),
                start: 0.0,
            }],
            dropped: Vec::new(),
            begin: None,
            #[cfg(feature = "convert")]
            chapters_behind: self.chapters_behind(control)?,
        })?;
        for file in &self.files {
            let mut demuxer = file.open(self.limits, control)?;
            let own_tracks = demuxer.info().tracks.clone();
            let mut chooser = file.plan.chooser();
            let choose = &mut |packet: &Packet<'_>| {
                let base = own_tracks.iter().find(|track| track.id == packet.track);
                let later = base.map_or(0, |track| (file.start / track.time_base.seconds(1)).round() as i64);
                match chooser.choose(packet) {
                    Choice::Keep(kept) => Choice::Keep(kept.moved(later)),
                    choice => choice,
                }
            };
            let change = |packet: NewPacket<'a>| {
                let pair =
                    pairs(&own_tracks, &tracks).and_then(|mut pairs| pairs.find(|(own, _)| own.id == packet.track));
                let Some((from, to)) = pair else {
                    return packet;
                };
                let rescale = Rescale {
                    from: from.time_base,
                    to: to.time_base,
                };
                packet.in_track(to.id, |ticks| rescale.ticks(ticks))
            };
            demuxer.copy_into(&mut *writer, None, choose, &change, &mut |part| sink(part))?;
        }
        sink(writer.finish()?)
    }
}
