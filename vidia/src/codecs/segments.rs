//! Cutting a track into segments that decode independently, so that they can run on several threads.

use std::borrow::Cow;

#[cfg(feature = "h264")]
use super::h264;
#[cfg(feature = "hevc")]
use super::hevc;
use super::parameters;
#[cfg(all(any(feature = "edit", feature = "repair"), any(feature = "h264", feature = "hevc")))]
use super::restart::Splicing;
#[cfg(feature = "vc1")]
use super::vc1;
#[cfg(any(feature = "h264", feature = "hevc"))]
use super::{
    Order, Place,
    nal::{self, Framing, UnitRole},
};
use crate::media::{Packet, Track, VideoCodec};

/// Parameter sets kept for the start of a later segment; more different ones than this do not occur in real streams.
#[cfg(any(feature = "h264", feature = "hevc"))]
const MAX_PARAMETER_SETS: usize = 512;

/// What a fresh decoder has to know before the first packet of a segment.
#[derive(Debug, Clone, Default)]
pub(crate) struct Prelude {
    pub(crate) config: Option<Vec<u8>>,
    /// Data of a packet without a picture, empty when nothing is needed.
    pub(crate) data: Vec<u8>,
}

impl Prelude {
    /// `None` when a decoder needs nothing but the configuration of the track.
    pub(crate) fn packet(&self, track: &Track) -> Option<Packet<'_>> {
        (self.config.is_some() || !self.data.is_empty()).then(|| Packet {
            track: track.id,
            offset: 0,
            pts: None,
            dts: None,
            key: false,
            new_config: self.config.clone(),
            data: Cow::Borrowed(&self.data),
        })
    }
}

/// Codecs whose stream is made of NAL units.
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) struct NalCodec {
    pub(super) framing_of: fn(&[u8]) -> Framing,
    role: fn(u8) -> UnitRole,
    /// Tells from the header of a slice that the picture may refer behind the restart before it. `None` when none can.
    is_leading: Option<fn(u8) -> bool>,
    /// The same without those that never do.
    #[cfg(feature = "edit")]
    needs_past: Option<fn(u8) -> bool>,
    /// Tells from supplemental information that decoding can start with the picture behind it, but for those that are
    /// shown before it.
    is_open_restart: Option<fn(&[u8]) -> bool>,
    /// Tells supplemental information that decoders have to know like a parameter set.
    is_note: Option<fn(&[u8]) -> bool>,
    /// Tells from the header of a slice that no other picture is predicted from it.
    is_disposable: fn(&[u8], u8) -> bool,
    #[cfg(any(feature = "edit", feature = "repair"))]
    pub(super) splicing: Splicing,
    /// Temporal layers that a configuration of the container announces, and a parameter set.
    layers: fn(&[u8]) -> Option<u8>,
    layers_of_set: fn(&[u8]) -> Option<u8>,
}

#[cfg(any(feature = "h264", feature = "hevc"))]
impl NalCodec {
    pub(super) const fn of(codec: VideoCodec) -> Option<Self> {
        match codec {
            #[cfg(feature = "h264")]
            VideoCodec::H264 => Some(Self {
                framing_of: h264::framing,
                role: h264::role,
                is_leading: None,
                #[cfg(feature = "edit")]
                needs_past: None,
                is_open_restart: Some(h264::is_recovery_point),
                is_note: Some(h264::is_note_of_x264),
                is_disposable: h264::is_disposable,
                #[cfg(any(feature = "edit", feature = "repair"))]
                splicing: Splicing::H264,
                layers: |_| None,
                layers_of_set: |_| None,
            }),
            #[cfg(feature = "hevc")]
            VideoCodec::Hevc => Some(Self {
                framing_of: hevc::framing,
                role: hevc::role,
                is_leading: Some(hevc::is_leading),
                #[cfg(feature = "edit")]
                needs_past: Some(hevc::needs_past),
                is_open_restart: None,
                is_note: None,
                is_disposable: hevc::is_disposable,
                #[cfg(any(feature = "edit", feature = "repair"))]
                splicing: Splicing::HEVC,
                layers: hevc::layers,
                layers_of_set: hevc::layers_of_set,
            }),
            _ => None,
        }
    }
}

#[cfg(any(feature = "h264", feature = "hevc"))]
struct NalStream {
    codec: NalCodec,
    framing: Framing,
    parameter_sets: Vec<Vec<u8>>,
    /// Temporal layers of the stream, zero as long as it is not known.
    layers: u8,
    /// Starts of open groups of pictures count as well; whether there were any.
    splits_open_groups: bool,
    has_open_groups: bool,
    /// Time of the picture that started the last open group. Those shown before it need the group before.
    group_time: Option<i64>,
    /// The same by the order of display, as some containers only tell when pictures are decoded.
    order: Order,
    place: Option<Place>,
    group_place: Option<Place>,
}

#[cfg(any(feature = "h264", feature = "hevc"))]
impl NalStream {
    fn new(track: &Track) -> Option<Self> {
        let codec = NalCodec::of(track.video()?.codec)?;
        Some(Self {
            framing: (codec.framing_of)(&track.codec_config),
            layers: (codec.layers)(&track.codec_config).unwrap_or(0),
            codec,
            parameter_sets: Vec::new(),
            splits_open_groups: false,
            has_open_groups: false,
            group_time: None,
            order: Order::new(track),
            place: None,
            group_place: None,
        })
    }

    /// Returns the parameter sets from before this packet when it starts a segment.
    fn observe(&mut self, packet: &Packet<'_>) -> Option<Vec<u8>> {
        let framing = packet
            .new_config
            .as_ref()
            .map_or(self.framing, |config| (self.codec.framing_of)(config));
        let scan = nal::scan(&packet.data, framing, self.codec.role);
        let is_open = self.splits_open_groups && !scan.restarts && packet.pts.is_some() && {
            let mut units = nal::NalUnits::new(&packet.data, framing, 0).flatten();
            let is_open_restart = self.codec.is_open_restart;
            is_open_restart.is_some_and(|test| units.any(|(_, unit)| test(unit)))
        };
        if self.splits_open_groups {
            self.place = self.order.place(packet);
        }
        if scan.restarts || is_open {
            self.group_time = packet.pts.filter(|_| is_open);
            self.group_place = self.place.filter(|_| is_open);
            self.has_open_groups |= is_open;
        }
        let known = (scan.restarts || is_open).then(|| self.known_sets());
        if packet.new_config.is_some() {
            self.framing = framing;
            self.layers = packet
                .new_config
                .as_ref()
                .and_then(|config| (self.codec.layers)(config))
                .unwrap_or(0);
            self.parameter_sets.clear();
        }
        let mut sets = scan.parameter_sets;
        if let Some(is_note) = self.codec.is_note {
            let units = nal::NalUnits::new(&packet.data, framing, 0).flatten();
            sets.extend(units.map(|(_, unit)| unit).filter(|unit| is_note(unit)));
        }
        for unit in sets {
            self.layers = (self.codec.layers_of_set)(unit).unwrap_or(self.layers);
            self.parameter_sets.retain(|known| known != unit);
            if self.parameter_sets.len() < MAX_PARAMETER_SETS {
                self.parameter_sets.push(unit.to_vec());
            }
        }
        known
    }

    /// All parameter sets seen so far, as the data of a packet.
    fn known_sets(&self) -> Vec<u8> {
        let mut data = Vec::new();
        for unit in &self.parameter_sets {
            self.framing.append(unit, &mut data);
        }
        data
    }

    /// For the packet observed last.
    fn is_leading(&self, packet: &Packet<'_>) -> bool {
        self.is_leading_by(packet, self.codec.is_leading)
    }

    #[cfg(feature = "edit")]
    fn needs_past(&self, packet: &Packet<'_>) -> bool {
        self.is_leading_by(packet, self.codec.needs_past)
    }

    fn is_leading_by(&self, packet: &Packet<'_>, by_header: Option<fn(u8) -> bool>) -> bool {
        if let (Some(time), Some(start)) = (packet.pts, self.group_time) {
            let is_before = self
                .place
                .zip(self.group_place)
                .is_some_and(|(place, start)| place < start);
            return time < start || is_before;
        }
        by_header.is_some_and(|is_leading| {
            self.all_slices(&packet.data, |unit| {
                unit.first().is_some_and(|&header| is_leading(header))
            })
        })
    }

    fn is_disposable(&self, data: &[u8]) -> bool {
        self.all_slices(data, |unit| (self.codec.is_disposable)(unit, self.layers))
    }

    fn all_slices(&self, data: &[u8], test: impl Fn(&[u8]) -> bool) -> bool {
        let is_slice = |header: u8| matches!((self.codec.role)(header), UnitRole::Picture | UnitRole::Restart);
        let units = nal::NalUnits::new(data, self.framing, 0).flatten();
        let mut slices = units
            .map(|(_, unit)| unit)
            .filter(|unit| unit.first().is_some_and(|&header| is_slice(header)))
            .peekable();
        slices.peek().is_some() && slices.all(test)
    }
}

/// Watches the packets of one track in decoding order.
pub(crate) struct Segmenter {
    #[cfg(feature = "edit")]
    without_packed: Option<fn(&[u8]) -> Option<&[u8]>>,
    #[cfg(feature = "edit")]
    is_placeholder: Option<fn(&[u8]) -> bool>,
    #[cfg(feature = "edit")]
    is_clean_restart: bool,
    #[cfg(feature = "edit")]
    closes_group: Option<fn(&[u8]) -> bool>,
    #[cfg(feature = "edit")]
    is_closed_group: bool,
    /// Latest configuration of the container.
    config: Option<Vec<u8>>,
    #[cfg(any(feature = "h264", feature = "hevc"))]
    nal: Option<NalStream>,
    /// Tells whether decoding can start at a packet without knowing anything of the stream before it.
    is_restart: Option<fn(&[u8]) -> bool>,
    is_leading: Option<fn(&[u8]) -> bool>,
    is_disposable: Option<fn(&[u8]) -> bool>,
    headers_of: Option<fn(&[u8]) -> Option<&[u8]>>,
    /// Settings that the stream itself repeated last.
    headers: Vec<u8>,
    every_picture_restarts: bool,
    /// Pictures of VC-1 do not tell their type without the settings.
    #[cfg(feature = "vc1")]
    vc1: Option<vc1::Scanner>,
}

impl Segmenter {
    pub(crate) fn new(track: &Track) -> Self {
        Self {
            #[cfg(feature = "edit")]
            without_packed: track
                .video()
                .and_then(|video| parameters::packed_picture_test(video.codec)),
            #[cfg(feature = "edit")]
            is_placeholder: track
                .video()
                .and_then(|video| parameters::placeholder_test(video.codec)),
            #[cfg(feature = "edit")]
            is_clean_restart: true,
            #[cfg(feature = "edit")]
            closes_group: track
                .video()
                .and_then(|video| parameters::closed_group_test(video.codec)),
            #[cfg(feature = "edit")]
            is_closed_group: false,
            config: None,
            #[cfg(any(feature = "h264", feature = "hevc"))]
            nal: NalStream::new(track),
            is_leading: track.video().and_then(|video| parameters::leading_test(video.codec)),
            is_disposable: track.video().and_then(|video| parameters::disposable_test(video.codec)),
            headers_of: track.video().and_then(|video| parameters::header_finder(video.codec)),
            headers: Vec::new(),
            is_restart: track.video().and_then(|video| parameters::key_test(video.codec)),
            every_picture_restarts: track.video().is_some_and(|video| video.codec == VideoCodec::Mjpeg),
            #[cfg(feature = "vc1")]
            vc1: track
                .video()
                .filter(|video| matches!(video.codec, VideoCodec::Wmv3 | VideoCodec::Vc1))
                .map(|video| vc1::Scanner::new(video, &track.codec_config)),
        }
    }

    /// Also starts segments at recovery points of H.264. Encoders promise that this works, but not all keep it: when such a
    /// segment has errors, the ones without open groups have to tell.
    #[cfg(all(any(feature = "check", feature = "edit"), any(feature = "h264", feature = "hevc")))]
    pub(crate) fn splitting_open_groups(mut self) -> Self {
        if let Some(nal) = &mut self.nal {
            nal.splits_open_groups = true;
        }
        self
    }

    /// Whether some segment so far started at a recovery point.
    #[cfg(all(feature = "check", any(feature = "h264", feature = "hevc")))]
    pub(crate) fn has_open_groups(&self) -> bool {
        self.nal.as_ref().is_some_and(|nal| nal.has_open_groups)
    }

    #[cfg(all(
        any(feature = "check", feature = "edit"),
        not(any(feature = "h264", feature = "hevc"))
    ))]
    pub(crate) const fn splitting_open_groups(self) -> Self {
        self
    }

    #[cfg(all(feature = "check", not(any(feature = "h264", feature = "hevc"))))]
    #[expect(clippy::unused_self, reason = "the same interface as with H.264")]
    pub(crate) const fn has_open_groups(&self) -> bool {
        false
    }

    /// Returns the prelude when a new segment can start at this packet. Codecs whose restart points are not known are
    /// one segment.
    pub(crate) fn observe(&mut self, packet: &Packet<'_>) -> Option<Prelude> {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        let data = self.nal.as_mut().and_then(|nal| nal.observe(packet));
        #[cfg(all(feature = "edit", any(feature = "h264", feature = "hevc")))]
        {
            self.is_clean_restart = self.nal.as_ref().is_none_or(|nal| nal.group_time.is_none());
        }
        #[cfg(not(any(feature = "h264", feature = "hevc")))]
        let data: Option<Vec<u8>> = None;
        #[cfg(feature = "vc1")]
        let data = data.or_else(|| {
            let scanner = self.vc1.as_mut()?;
            if let Some(config) = &packet.new_config {
                scanner.read_settings(config);
            }
            scanner.read_settings(&packet.data);
            scanner
                .is_restart(&packet.data, packet.key)
                .then(|| self.headers.clone())
        });
        let data = data.or_else(|| self.is_restart?(&packet.data).then(|| self.headers.clone()));
        if let Some(headers) = self.headers_of.and_then(|headers_of| headers_of(&packet.data)) {
            headers.clone_into(&mut self.headers);
        }
        #[cfg(feature = "edit")]
        if data.is_some() {
            self.is_closed_group = self.closes_group.is_some_and(|test| test(&packet.data));
        }
        let prelude = data.map(|data| Prelude {
            config: self.config.clone(),
            data,
        });
        if let Some(config) = &packet.new_config {
            self.config = Some(config.clone());
        }
        prelude
    }

    /// Whether the packets of the codec tell where decoding can start, so that the container does not have to.
    #[cfg(feature = "edit")]
    pub(crate) const fn knows_restarts(&self) -> bool {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        if self.nal.is_some() {
            return true;
        }
        #[cfg(feature = "vc1")]
        if self.vc1.is_some() {
            return true;
        }
        self.is_restart.is_some()
    }

    /// Whether the last segment started at a picture that cuts all ties, not only at a recovery point.
    #[cfg(feature = "edit")]
    pub(crate) const fn is_clean_restart(&self) -> bool {
        self.is_clean_restart
    }

    /// Whether pictures behind a restart may depend on those before it.
    #[cfg(feature = "check")]
    pub(crate) fn has_leading_pictures(&self) -> bool {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        if let Some(nal) = &self.nal {
            return nal.codec.is_leading.is_some() || nal.splits_open_groups && nal.codec.is_open_restart.is_some();
        }
        #[cfg(feature = "vc1")]
        if self.vc1.is_some() {
            return true;
        }
        self.is_leading.is_some()
    }

    /// Whether a unit of the packet looks like a part of a picture. Codecs without units do not tell.
    #[cfg(feature = "repair")]
    pub(crate) fn may_hold_picture(&self, packet: &Packet<'_>) -> bool {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        if let Some(nal) = &self.nal {
            return nal.all_slices(&packet.data, |_| true);
        }
        let _ = (self, packet);
        true
    }

    /// Whether the packet, when it follows a restart directly, belongs to the pictures before that. A decoder that
    /// started there leaves it out without an error.
    pub(crate) fn is_leading(&self, packet: &Packet<'_>) -> bool {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        if let Some(nal) = &self.nal {
            return nal.is_leading(packet);
        }
        #[cfg(feature = "vc1")]
        if let Some(scanner) = &self.vc1 {
            return scanner.is_bidirectional(&packet.data);
        }
        self.is_leading.is_some_and(|is_leading| is_leading(&packet.data))
    }

    /// The same, but not for pictures that a decoder can show which started with the restart.
    #[cfg(feature = "edit")]
    pub(crate) fn needs_past(&self, packet: &Packet<'_>) -> bool {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        if let Some(nal) = &self.nal {
            return nal.needs_past(packet);
        }
        !self.is_closed_group && self.is_leading(packet)
    }

    /// Whether the picture lies between two others that are coded before it, as far as this can be told from the packet
    /// alone.
    pub(crate) fn is_bidirectional(&self, packet: &Packet<'_>) -> bool {
        #[cfg(feature = "vc1")]
        if let Some(scanner) = &self.vc1 {
            return scanner.is_bidirectional(&packet.data);
        }
        self.is_leading
            .is_some_and(|is_bidirectional| is_bidirectional(&packet.data))
    }

    /// The first picture of a packet that has another one packed behind it.
    #[cfg(feature = "edit")]
    pub(crate) fn without_packed_picture<'p>(&self, packet: &'p Packet<'_>) -> Option<&'p [u8]> {
        self.without_packed.and_then(|test| test(&packet.data))
    }

    /// Whether the packet only stands for a picture that was packed with an earlier one.
    #[cfg(feature = "edit")]
    pub(crate) fn is_placeholder(&self, packet: &Packet<'_>) -> bool {
        self.is_placeholder.is_some_and(|test| test(&packet.data))
    }

    /// Whether the packet only says that the picture before it is shown longer: it is empty, or in MPEG-4 of AVI files has
    /// one byte.
    #[cfg(feature = "edit")]
    pub(crate) fn is_repeat(&self, packet: &Packet<'_>) -> bool {
        packet.data.len() <= usize::from(self.is_placeholder.is_some())
    }

    /// What a decoder has to know to start with the packet observed last, where that is possible.
    pub(crate) fn known(&self) -> Prelude {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        let data = self.nal.as_ref().map(NalStream::known_sets);
        #[cfg(any(feature = "h264", feature = "hevc"))]
        let data = data.unwrap_or_else(|| self.headers.clone());
        #[cfg(not(any(feature = "h264", feature = "hevc")))]
        let data = self.headers.clone();
        Prelude {
            config: self.config.clone(),
            data,
        }
    }

    /// Whether the packet can be left out without any effect on other pictures.
    pub(crate) fn is_disposable(&self, packet: &Packet<'_>) -> bool {
        #[cfg(any(feature = "h264", feature = "hevc"))]
        if let Some(nal) = &self.nal {
            return nal.is_disposable(&packet.data);
        }
        self.every_picture_restarts
            || self.is_leading(packet)
            || self.is_disposable.is_some_and(|test| test(&packet.data))
    }
}
