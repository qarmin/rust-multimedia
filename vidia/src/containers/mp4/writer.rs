//! Copying packets of an MP4 file into a new one.

#[cfg(feature = "edit")]
use super::edits::LastShown;
use super::{
    FIRST_DESCRIPTION, Mp4Demuxer,
    assembly::{Described, FTYP, MediaData, NewTrack, Placed, add_to_box, assemble, copy_box, put, write_box},
    boxes::{Boxes, FourCc, Mp4Box, kind},
    chapters, light,
    movie::Mp4Track,
    sample_entry::{COLOR, COLOR_BY_CODES, FIELDS, FULL_RANGE, PIXEL_ASPECT, has_color_codes, packing_of_pcm},
    tables::SoundPacking,
};
#[cfg(feature = "repair")]
use crate::containers::rewrite::FindPictures;
use crate::{
    containers::{
        output::Output,
        rewrite::{BoxedWriter, Changes, Details, Grain, NewPacket, NewVideo, Rewrite, Writer},
    },
    error::{Error, Result},
    media::{ColorInfo, PixelAspect, Scanning, TrackKind},
};

/// What `moov` has besides the tracks and is still true for the new file.
const COPIED_BOXES: [FourCc; 2] = [*b"meta", *b"iods"];
const USER_DATA: FourCc = *b"udta";
/// Order of fields in frames that hold the lines of both in turn.
const TOP_LINE_EARLY: u8 = 9;
const TOP_LINE_LATE: u8 = 14;

impl Mp4Track<'_> {
    /// How the sound of a new file is counted, which may have had no samples yet.
    fn new_packing(&self) -> Option<SoundPacking> {
        if let Some(table) = &self.table {
            return table.packing;
        }
        let TrackKind::Audio { channels, .. } = self.info.kind else {
            return None;
        };
        let path = [kind::MDIA, kind::MINF, kind::STBL, kind::STSD];
        let stsd = path.iter().try_fold(self.trak, |parent, &kind| parent.child(kind))?;
        packing_of_pcm(&stsd, channels)
    }

    fn grain(&self) -> Option<Grain> {
        self.table.as_ref()?.grain()
    }
}

struct Mp4Writer<'a> {
    source: Mp4Demuxer<'a>,
    /// Of every track, in the order of the demuxer.
    tracks: Vec<TrackWriter>,
    media: MediaData<'a>,
    /// Seconds that the new file shows.
    duration: Option<f64>,
    video: Option<NewVideo>,
    changes: Changes,
}

/// The body of `fiel`: how many fields a sample has, and their order.
pub(super) const fn fields_of(scanning: Scanning) -> [u8; 2] {
    match scanning {
        Scanning::Progressive => [1, 0],
        Scanning::Interlaced { top_first: Some(true) } => [2, TOP_LINE_EARLY],
        Scanning::Interlaced { top_first: Some(false) } => [2, TOP_LINE_LATE],
        Scanning::Interlaced { top_first: None } | Scanning::SeparateFields => [2, 0],
    }
}

pub(super) fn write_color(out: &mut Vec<u8>, color: ColorInfo) {
    write_box(out, COLOR, |out| {
        out.extend_from_slice(&COLOR_BY_CODES);
        for code in color.codes() {
            out.extend_from_slice(&u16::from(code).to_be_bytes());
        }
        out.push(if color.full_range { FULL_RANGE } else { 0 });
    });
}

/// The shape of samples, where they are not square.
pub(super) fn write_shape(out: &mut Vec<u8>, shape: PixelAspect) {
    if shape != PixelAspect::SQUARE {
        write_box(out, PIXEL_ASPECT, |out| {
            put(out, shape.width());
            put(out, shape.height());
        });
    }
}

/// The new `stsd` and the size on the screen. Boxes about the look of the pictures come from the old description.
fn describe(trak: Mp4Box<'_>, video: &NewVideo) -> Option<Described> {
    let path = [kind::MDIA, kind::MINF, kind::STBL, kind::STSD];
    let stsd = path.iter().try_fold(trak, |parent, &kind| parent.child(kind));
    let mut extras = Vec::new();
    for child in stsd
        .map(|stsd| super::sample_entry::boxes_of_video(&stsd))
        .into_iter()
        .flatten()
    {
        // a profile of ICC stays
        if child.kind == COLOR && !(video.color.is_some() && has_color_codes(&child)) {
            copy_box(&mut extras, &child);
        }
    }
    if let Some(color) = video.color {
        write_color(&mut extras, color);
    }
    let entry = video.mp4_entry.clone()?;
    light::write(&mut extras, video.hdr, entry.get(4..).and_then(<[u8]>::first_chunk));
    let shape = video.pixel_aspect;
    write_shape(&mut extras, shape);
    if let Some(scanning) = video.scanning {
        write_box(&mut extras, FIELDS, |out| out.extend(fields_of(scanning)));
    }
    Some(Described {
        entry: add_to_box(entry, &extras),
        screen: shape.on_screen((video.width, video.height)),
    })
}

struct TrackWriter {
    samples: Vec<Placed>,
    description: u32,
    end: Option<i64>,
}

impl<'a> Writer<'a> for Mp4Writer<'a> {
    fn add(&mut self, mut packet: NewPacket<'a>) -> Result<()> {
        let mut tracks = self.source.tracks.iter().zip(&mut self.tracks).enumerate();
        let Some((index, (source, track))) = tracks.find(|(_, (source, _))| source.info.id == packet.track) else {
            return Ok(());
        };
        let is_new = self.video.as_ref().is_some_and(|video| video.track == packet.track);
        if let Some(config) = packet.config.as_ref().filter(|_| !is_new) {
            track.description = source.description_of(config);
        }
        if let Some(grain) = source.grain() {
            packet.trim(grain);
        }
        let size = u32::try_from(packet.data.len()).map_err(|_| Error::LimitExceeded {
            what: "sample size in bytes",
            limit: u64::from(u32::MAX),
        })?;
        let pts = packet.pts.or(packet.dts).unwrap_or(0);
        // short packets of sound may begin at the same time when the clock of the track is slow
        let step = i64::from(source.info.video().is_some());
        let after = track.samples.last().map(|last| last.dts.saturating_add(step));
        let dts = packet.dts.unwrap_or(pts).max(after.unwrap_or(i64::MIN));
        let (position, starts_chunk) = self.media.place(index);
        self.media.output.add(packet.data);
        // decoding is over earlier than the display by as much as it begins earlier
        track.end = packet
            .details
            .end
            .map(|end| end.saturating_sub(pts.saturating_sub(dts)));
        track.samples.push(Placed {
            position,
            size,
            dts,
            composition: i32::try_from(pts.saturating_sub(dts)).unwrap_or(0),
            key: packet.key,
            description: track.description,
            starts_chunk,
        });
        Ok(())
    }

    #[cfg(feature = "convert")]
    fn spill(&mut self, spill: &std::sync::Arc<crate::containers::output::Spill>) -> Result<()> {
        self.media.output.spill(spill)
    }

    fn finish(self: Box<Self>) -> Result<Output<'a>> {
        let moov = &self.source.moov;
        let mvhd = moov.child(kind::MVHD).ok_or(Error::Malformed {
            what: "moov box without mvhd box",
            offset: moov.offset,
        })?;
        let tracks = self.source.tracks.iter().zip(self.tracks);
        let mut tracks: Vec<_> = tracks
            .map(|(source, track)| NewTrack {
                described: None,
                trak: source.trak,
                samples: track.samples,
                media_scale: source.info.time_base.denominator,
                shift: 0,
                end: track.end,
                packing: source.new_packing(),
                limit: self
                    .duration
                    .map(|seconds| (seconds * f64::from(source.info.time_base.denominator)).round() as i64),
            })
            .collect();
        let mut others = Vec::new();
        for child in moov.children().flatten() {
            if child.kind == USER_DATA {
                chapters::copy_user_data(&mut others, &child, &self.changes);
            } else if COPIED_BOXES.contains(&child.kind) {
                copy_box(&mut others, &child);
            }
        }
        if moov.child(USER_DATA).is_none() {
            chapters::add_user_data(&mut others, &self.changes);
        }
        if let Some(video) = &self.video {
            let index = self.source.tracks.iter().position(|track| track.info.id == video.track);
            if let Some(track) = index.and_then(|index| tracks.get_mut(index)) {
                track.described = describe(track.trak, video);
            }
        }
        let ftyp = Boxes::new(self.source.data, 0)
            .next()
            .and_then(Result::ok)
            .filter(|first| first.kind == FTYP);
        Ok(assemble(
            self.source.data,
            ftyp,
            &mvhd,
            self.source.movie_scale,
            &tracks,
            &others,
            self.media.output,
        ))
    }
}

impl<'a> Mp4Demuxer<'a> {
    fn new_writer(&self, changes: &Changes) -> Mp4Writer<'a> {
        let own_changes = changes.clone();
        #[cfg(feature = "convert")]
        let own_changes = self.with_own_chapters(own_changes);
        let tracks = self.tracks.iter().map(|_| TrackWriter {
            samples: Vec::new(),
            description: FIRST_DESCRIPTION,
            end: None,
        });
        Mp4Writer {
            tracks: tracks.collect(),
            media: MediaData::new(self.data),
            duration: changes.duration(),
            source: self.clone(),
            video: None,
            changes: own_changes,
        }
    }

    /// Chapters in a track of text come along with it, those of files behind this one as well.
    #[cfg(feature = "convert")]
    fn with_own_chapters(&self, mut changes: Changes) -> Changes {
        let is_in_user_data = |udta: Mp4Box<'_>| !chapters::read(&udta).is_empty();
        if !changes.chapters_behind.is_empty()
            && !self.moov.child(USER_DATA).is_some_and(is_in_user_data)
            && !self.own_story().chapters.is_empty()
        {
            changes.chapters_behind.clear();
        }
        changes
    }
}

impl<'a> Rewrite<'a> for Mp4Demuxer<'a> {
    #[cfg(feature = "edit")]
    fn begin_at(&mut self, begin: crate::containers::rewrite::Begin) -> Result<bool> {
        let bases: Vec<_> = self.tracks.iter().map(|track| track.info.time_base).collect();
        let Some(place) = self.tracks.iter().position(|track| track.info.id == begin.track) else {
            return Ok(false);
        };
        let seconds = bases.get(place).map_or(0.0, |base| base.seconds(begin.pts));
        crate::containers::Demuxer::rewind(self);
        for (index, base) in bases.into_iter().enumerate() {
            self.go_to(index, (seconds / base.seconds(1)) as i64)?;
        }
        Ok(true)
    }

    #[cfg(feature = "edit")]
    fn shown_until(&self, track: u32) -> Result<Option<i64>> {
        let known = self.tracks.iter().find(|known| known.info.id == track);
        match known.map(|known| known.last_shown) {
            None | Some(LastShown::Everything) => Ok(None),
            Some(LastShown::Until(_)) if known.is_some_and(|known| known.shows_end) => Ok(None),
            Some(LastShown::Until(end) | LastShown::Cut(end)) => Ok(Some(end)),
            Some(LastShown::SeveralPieces) => Err(Error::Unsupported(
                "changing a file whose edit list puts several pieces of a track together".to_owned(),
            )),
        }
    }

    #[cfg(feature = "edit")]
    fn leaves_out(&self, track: u32) -> bool {
        let known = self.tracks.iter().find(|known| known.info.id == track);
        known.is_some_and(|known| matches!(known.last_shown, LastShown::Cut(_)))
    }

    #[cfg(feature = "repair")]
    fn relink(&mut self) -> bool {
        self.find_shifts()
    }

    #[cfg(feature = "repair")]
    fn mend(&mut self, find: &mut FindPictures<'_>) -> Result<bool> {
        let is_misplaced = self.find_misplaced(find)?;
        let is_reordered = self.find_lost_order()? | self.find_wrong_order()?;
        Ok(is_reordered || is_misplaced)
    }

    #[cfg(feature = "repair")]
    fn may_lack_tracks(&self) -> bool {
        self.moov.overruns
    }

    fn writer(&self, changes: &Changes) -> Result<BoxedWriter<'a>> {
        Ok(Box::new(self.new_writer(changes)))
    }

    #[cfg(feature = "convert")]
    fn writer_with(&self, changes: &Changes, video: &NewVideo) -> Result<BoxedWriter<'a>> {
        if video.mp4_entry.is_none() {
            return Err(Error::Unsupported("this codec in MP4".to_owned()));
        }
        Ok(Box::new(Mp4Writer {
            video: Some(video.clone()),
            ..self.new_writer(changes)
        }))
    }

    fn last_details(&self) -> Details {
        Details {
            end: self.last_end,
            extras: Vec::new(),
        }
    }

    #[cfg(feature = "convert")]
    fn sample_name(&self, track: u32) -> Option<[u8; 4]> {
        self.entry_name(track)
    }

    #[cfg(feature = "convert")]
    fn sound_settings(&self, track: u32) -> Option<crate::containers::convert::SoundSettings> {
        self.settings_of_sound(track)
    }

    #[cfg(feature = "convert")]
    fn text_format(&self, track: u32) -> Option<crate::containers::convert::TextFormat> {
        self.text_format_of(track)
    }

    #[cfg(feature = "convert")]
    fn label(&self, track: u32) -> crate::containers::convert::Label {
        self.label_of(track)
    }

    #[cfg(feature = "convert")]
    fn story(&self) -> crate::containers::convert::Story {
        self.own_story()
    }

    /// An edit hides what comes before the beginning.
    #[cfg(feature = "edit")]
    fn abilities(&self, track: u32) -> crate::containers::rewrite::Abilities {
        use crate::containers::rewrite::Abilities;

        Abilities {
            first_time: i64::MIN,
            cuts_sound: self
                .tracks
                .iter()
                .any(|known| known.info.id == track && known.grain().is_some()),
            splits_frames: false,
            needs_times: false,
            takes_guesses: false,
        }
    }
}
