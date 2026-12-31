//! The beginnings of sequence and frame headers, sections 5.5 and 5.9 of the specification of AV1.

use crate::decoders::common::bit_reader::BitReader;

/// Frames that the decoder stores for later ones.
pub(super) const SLOTS: usize = 8;
/// References of an inter frame.
const REFERENCES: usize = 7;
const SLOT_BITS: u32 = 3;
/// Value of `seq_force_screen_content_tools` and `seq_force_integer_mv` that leaves it to the frames.
const SELECTED_BY_FRAME: u32 = 2;

/// Lengths of the fields for the times of a decoder model.
#[derive(Debug, Clone, Default)]
struct DecoderModel {
    removal_time_bits: u32,
    presentation_time_bits: u32,
}

#[derive(Debug, Clone, Copy)]
struct OperatingPoint {
    layers: u32,
    has_decoder_model: bool,
}

impl OperatingPoint {
    const fn contains(self, layers: Layers) -> bool {
        self.layers >> layers.temporal & 1 == 1 && self.layers >> (layers.spatial + 8) & 1 == 1
    }
}

/// As much of a sequence header as is needed to read the beginning of frame headers.
#[derive(Debug, Clone)]
pub(super) struct Sequence {
    has_reduced_header: bool,
    has_equal_intervals: bool,
    model: Option<DecoderModel>,
    operating_points: Vec<OperatingPoint>,
    pub(super) size: (u32, u32),
    /// Lengths of a frame number and of the difference of two.
    frame_number_bits: Option<(u32, u32)>,
    order_bits: u32,
    screen_content_tools: u32,
    integer_vectors: u32,
}

/// A number of bits that is told by as many zeros in front of it.
fn skip_variable_length(bits: &mut BitReader<'_>) {
    let zeros = (0..32).take_while(|_| !bits.flag()).count() as u32;
    bits.skip(zeros);
}

impl Sequence {
    /// `None` when the header is broken.
    pub(super) fn parse(payload: &[u8]) -> Option<Self> {
        const LEVEL_WITH_TIER: u32 = 7;
        let bits = &mut BitReader::new(payload);
        // profile, whether the stream is a still picture
        bits.skip(3 + 1);
        let mut sequence = Self {
            has_reduced_header: bits.flag(),
            has_equal_intervals: false,
            model: None,
            operating_points: Vec::new(),
            size: (0, 0),
            frame_number_bits: None,
            order_bits: 0,
            screen_content_tools: SELECTED_BY_FRAME,
            integer_vectors: SELECTED_BY_FRAME,
        };
        if sequence.has_reduced_header {
            bits.skip(5);
        } else {
            let delay_bits = sequence.read_timing(bits);
            let has_display_delay = bits.flag();
            for _ in 0..=bits.read(5) {
                let layers = bits.read(12);
                if bits.read(5) > LEVEL_WITH_TIER {
                    bits.skip(1);
                }
                let has_decoder_model = sequence.model.is_some() && bits.flag();
                if has_decoder_model {
                    bits.skip(2 * delay_bits + 1);
                }
                if has_display_delay && bits.flag() {
                    bits.skip(4);
                }
                sequence.operating_points.push(OperatingPoint {
                    layers,
                    has_decoder_model,
                });
            }
        }
        sequence.read_size_and_tools(bits);
        (!bits.is_overread()).then_some(sequence)
    }

    #[cfg(all(feature = "repair", feature = "mp4"))]
    pub(super) const fn order_bits(&self) -> u32 {
        self.order_bits
    }

    /// Whether frames of these layers belong to the operating point that is decoded, the first one.
    pub(super) fn decodes(&self, layers: Layers) -> bool {
        let point = self.operating_points.first();
        point.is_none_or(|point| point.layers == 0 || point.contains(layers))
    }

    /// Returns the length of the delays that operating points tell.
    fn read_timing(&mut self, bits: &mut BitReader<'_>) -> u32 {
        if !bits.flag() {
            return 0;
        }
        // units in a tick and ticks in a second
        bits.skip(32 + 32);
        self.has_equal_intervals = bits.flag();
        if self.has_equal_intervals {
            skip_variable_length(bits);
        }
        if !bits.flag() {
            return 0;
        }
        let delay_bits = bits.read(5) + 1;
        bits.skip(32);
        self.model = Some(DecoderModel {
            removal_time_bits: bits.read(5) + 1,
            presentation_time_bits: bits.read(5) + 1,
        });
        delay_bits
    }

    fn read_size_and_tools(&mut self, bits: &mut BitReader<'_>) {
        let width_bits = bits.read(4) + 1;
        let height_bits = bits.read(4) + 1;
        self.size = (bits.read(width_bits) + 1, bits.read(height_bits) + 1);
        if !self.has_reduced_header && bits.flag() {
            let difference_bits = bits.read(4) + 2;
            self.frame_number_bits = Some((difference_bits + bits.read(3) + 1, difference_bits));
        }
        // superblocks of 128 samples, filter intra, filter of intra edges
        bits.skip(3);
        if self.has_reduced_header {
            return;
        }
        // compound of inter and intra, masks, warped motion, two filters
        bits.skip(4);
        let has_order = bits.flag();
        if has_order {
            // weights by distance, motion vectors of references
            bits.skip(2);
        }
        if !bits.flag() {
            self.screen_content_tools = bits.read(1);
        }
        if self.screen_content_tools > 0 && !bits.flag() {
            self.integer_vectors = bits.read(1);
        }
        if has_order {
            self.order_bits = bits.read(3) + 1;
        }
    }
}

/// Layers that the header of an open bitstream unit tells.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Layers {
    pub(super) temporal: u32,
    pub(super) spatial: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrameKind {
    Key,
    Inter,
    /// Intra blocks only, other frames stay available.
    Intra,
    /// Refreshes everything, may have another size.
    Switch,
}

/// What a frame reads and replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FrameStart {
    /// Shows a stored frame again, which refreshes all slots if it is a key frame.
    Existing { slot: usize },
    Frame {
        kind: FrameKind,
        /// Slots of the frames it may be predicted from.
        references: Vec<usize>,
        /// One bit for each slot that this frame replaces.
        refresh: u8,
    },
}

/// What a frame that is not a stored one tells besides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FrameFacts {
    pub(super) is_shown: bool,
    /// Its number in the order of display, which begins again after some bits.
    pub(super) order: u32,
}

/// Reads bit fields that depend on the sequence.
struct FrameReader<'a, 's> {
    bits: BitReader<'a>,
    sequence: &'s Sequence,
    facts: FrameFacts,
}

impl FrameStart {
    /// `None` when the header is broken.
    pub(super) fn parse(payload: &[u8], sequence: &Sequence, layers: Layers) -> Option<Self> {
        Self::with_facts(payload, sequence, layers).map(|(start, _)| start)
    }

    pub(super) fn with_facts(payload: &[u8], sequence: &Sequence, layers: Layers) -> Option<(Self, FrameFacts)> {
        let mut reader = FrameReader {
            bits: BitReader::new(payload),
            sequence,
            facts: FrameFacts::default(),
        };
        let start = reader.start(layers);
        (!reader.bits.is_overread()).then_some((start, reader.facts))
    }
}

impl FrameReader<'_, '_> {
    fn start(&mut self, layers: Layers) -> FrameStart {
        let sequence = self.sequence;
        if sequence.has_reduced_header {
            return FrameStart::Frame {
                kind: FrameKind::Key,
                references: Vec::new(),
                refresh: u8::MAX,
            };
        }
        if self.bits.flag() {
            let slot = self.slot();
            return FrameStart::Existing { slot };
        }
        let kind = match self.bits.read(2) {
            0 => FrameKind::Key,
            1 => FrameKind::Inter,
            2 => FrameKind::Intra,
            _ => FrameKind::Switch,
        };
        let is_shown = self.bits.flag();
        if let Some(model) = sequence
            .model
            .as_ref()
            .filter(|_| is_shown && !sequence.has_equal_intervals)
        {
            self.bits.skip(model.presentation_time_bits);
        }
        if !is_shown {
            // whether it can be shown later
            self.bits.skip(1);
        }
        let refreshes_all = kind == FrameKind::Switch || (kind == FrameKind::Key && is_shown);
        let is_resilient = refreshes_all || self.bits.flag();
        self.skip_tools();
        if let Some((number_bits, _)) = sequence.frame_number_bits {
            self.bits.skip(number_bits);
        }
        if kind != FrameKind::Switch {
            // whether the size differs from that of the sequence
            self.bits.skip(1);
        }
        self.facts = FrameFacts {
            is_shown,
            order: self.bits.read(sequence.order_bits),
        };
        let is_intra = matches!(kind, FrameKind::Key | FrameKind::Intra);
        if !is_intra && !is_resilient {
            // the reference whose probabilities it starts with
            self.bits.skip(SLOT_BITS);
        }
        self.skip_removal_times(layers);
        let refresh = if refreshes_all {
            u8::MAX
        } else {
            self.bits.read(8) as u8
        };
        if is_intra {
            return FrameStart::Frame {
                kind,
                references: Vec::new(),
                refresh,
            };
        }
        if is_resilient {
            self.bits.skip(sequence.order_bits * SLOTS as u32);
        }
        FrameStart::Frame {
            kind,
            references: self.references(),
            refresh,
        }
    }

    fn slot(&mut self) -> usize {
        self.bits.read(SLOT_BITS) as usize
    }

    fn skip_tools(&mut self) {
        // whether the probabilities stay as they are
        self.bits.skip(1);
        let has_screen_tools = match self.sequence.screen_content_tools {
            SELECTED_BY_FRAME => self.bits.flag(),
            fixed => fixed != 0,
        };
        if has_screen_tools && self.sequence.integer_vectors == SELECTED_BY_FRAME {
            self.bits.skip(1);
        }
    }

    fn skip_removal_times(&mut self, layers: Layers) {
        let Some(model) = &self.sequence.model else { return };
        if !self.bits.flag() {
            return;
        }
        for point in &self.sequence.operating_points {
            if point.has_decoder_model && (point.layers == 0 || point.contains(layers)) {
                self.bits.skip(model.removal_time_bits);
            }
        }
    }

    fn references(&mut self) -> Vec<usize> {
        if self.sequence.order_bits > 0 && self.bits.flag() {
            // only two are told, the others are found among all by their order
            return (0..SLOTS).collect();
        }
        (0..REFERENCES)
            .map(|_| {
                let slot = self.slot();
                if let Some((_, difference_bits)) = self.sequence.frame_number_bits {
                    self.bits.skip(difference_bits);
                }
                slot
            })
            .collect()
    }
}
