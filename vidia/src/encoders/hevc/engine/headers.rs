//! Parameter sets and the slice header of a stream of the profiles Main and Main 10.

use crate::encoders::{
    common::Look,
    hevc::engine::{
        SetNumbers,
        bitwriter::{BitWriter, nal_unit},
        frame::{CTB_LOG2, MIN_CB_LOG2, ZONE_LOG2},
        inter::MAX_MERGE_CANDIDATES,
    },
};

pub const NAL_IDR_N_LP: u8 = 20;
pub const NAL_TRAIL_R: u8 = 1;
pub const NAL_TRAIL_N: u8 = 0;
const NAL_VPS: u8 = 32;
const NAL_SPS: u8 = 33;
const NAL_PPS: u8 = 34;
const LEVEL_IDC: u64 = 153;
const MAX_TB_LOG2: u32 = 5;
const LEAST_DEPTH: u32 = 8;

/// `general_profile_idc`, which is also the place of its compatibility flag.
const MAIN: u32 = 1;
const MAIN_10: u32 = 2;

fn profile_tier_level(w: &mut BitWriter, depth: u32) {
    const FLAGS: u32 = 32;
    let flag = |profile: u32| 1_u64 << (FLAGS - 1 - profile);
    // every decoder of Main 10 can decode Main too
    let (profile, compatible) = if depth > LEAST_DEPTH {
        (MAIN_10, flag(MAIN_10))
    } else {
        (MAIN, flag(MAIN) | flag(MAIN_10))
    };
    w.bits(0, 2);
    w.bit(false);
    w.bits(profile.into(), 5);
    w.bits(compatible, FLAGS);
    w.bit(true);
    w.bit(false);
    w.bit(false);
    w.bit(true);
    w.bits(0, 43);
    w.bit(false);
    w.bits(LEVEL_IDC, 8);
}

/// Everything the parameter sets say about a stream.
#[derive(Clone, Copy)]
pub struct StreamParams {
    pub width: usize,
    pub height: usize,
    pub crop_right: usize,
    pub crop_bottom: usize,
    pub deblock: bool,
    pub sao: bool,
    pub b_frames: usize,
    pub look: Look,
    pub numbers: SetNumbers,
    /// Bits of a sample.
    pub depth: u32,
}

const VIDEO_FORMAT_UNSPECIFIED: u64 = 5;
/// The aspect ratio has two numbers of its own (table E.1).
const OWN_ASPECT: u64 = 255;

/// The part of `vui_parameters()` that tells the shape of the pixels and how samples become colours, clause E.2.1.
fn usability(w: &mut BitWriter, look: Look) {
    const FLAGS_BEHIND: u32 = 7;
    w.bit(look.pixel_aspect.is_some());
    if let Some((width, height)) = look.pixel_aspect {
        w.bits(OWN_ASPECT, 8);
        w.bits(width.into(), 16);
        w.bits(height.into(), 16);
    }
    // overscan
    w.bit(false);
    let tells_signal = look.full_range || look.color_codes.is_some();
    w.bit(tells_signal);
    if tells_signal {
        w.bits(VIDEO_FORMAT_UNSPECIFIED, 3);
        w.bit(look.full_range);
        w.bit(look.color_codes.is_some());
        for code in look.color_codes.into_iter().flatten() {
            w.bits(code.into(), 8);
        }
    }
    w.bits(0, FLAGS_BEHIND);
}

pub fn parameter_sets(sp: &StreamParams, out: &mut Vec<u8>) {
    let StreamParams {
        width,
        height,
        crop_right,
        crop_bottom,
        deblock,
        sao,
        b_frames,
        look,
        numbers,
        depth,
    } = *sp;
    let mut w = BitWriter::new();
    w.bits(numbers.video.into(), 4);
    w.bit(true);
    w.bit(true);
    w.bits(0, 6);
    w.bits(0, 3);
    w.bit(true);
    w.bits(0xffff, 16);
    profile_tier_level(&mut w, depth);
    w.bit(true);
    w.ue(0);
    w.ue(0);
    w.ue(0);
    w.bits(0, 6);
    w.ue(0);
    w.bit(false);
    w.bit(false);
    w.trailing_bits();
    nal_unit(NAL_VPS, &w.into_bytes(), out);

    let mut w = BitWriter::new();
    w.bits(numbers.video.into(), 4);
    w.bits(0, 3);
    w.bit(true);
    profile_tier_level(&mut w, depth);
    w.ue(numbers.sequence);
    w.ue(1);
    w.ue(width as u32);
    w.ue(height as u32);
    let crop = crop_right > 0 || crop_bottom > 0;
    w.bit(crop);
    if crop {
        w.ue(0);
        w.ue((crop_right / 2) as u32);
        w.ue(0);
        w.ue((crop_bottom / 2) as u32);
    }
    w.ue(depth - LEAST_DEPTH);
    w.ue(depth - LEAST_DEPTH);
    w.ue(4);
    w.bit(true);
    let levels = if b_frames > 0 { b_frames.ilog2() } else { 0 };
    let kept_back = look.kept_back.max(if b_frames > 0 { levels + 1 } else { 0 });
    w.ue(kept_back + 1);
    w.ue(kept_back);
    w.ue(0);
    w.ue((MIN_CB_LOG2 - 3) as u32);
    w.ue((CTB_LOG2 - MIN_CB_LOG2) as u32);
    w.ue(0);
    w.ue(MAX_TB_LOG2 - 2);
    // max_transform_hierarchy_depth_inter: blocks in two parts would have to be split with zero
    w.ue(1);
    w.ue(0);
    w.bit(false);
    w.bit(false);
    w.bit(sao);
    w.bit(false);
    w.ue(0);
    w.bit(false);
    w.bit(true);
    w.bit(false);
    let has_look = Look { kept_back: 0, ..look } != Look::default();
    w.bit(has_look);
    if has_look {
        usability(&mut w, look);
    }
    w.bit(false);
    w.trailing_bits();
    nal_unit(NAL_SPS, &w.into_bytes(), out);

    let mut w = BitWriter::new();
    w.ue(numbers.picture);
    w.ue(numbers.sequence);
    w.bit(false);
    w.bit(false);
    w.bits(0, 3);
    // sign_data_hiding_enabled_flag
    w.bit(true);
    w.bit(false);
    w.ue(0);
    w.ue(0);
    w.se(0);
    w.bit(false);
    w.bit(false);
    // a quantiser for each zone
    w.bit(true);
    w.ue((CTB_LOG2 - ZONE_LOG2) as u32);
    w.se(0);
    w.se(0);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(true);
    w.bit(false);
    w.bit(!deblock);
    if deblock {
        w.se(0);
        w.se(0);
    }
    w.bit(false);
    w.bit(false);
    w.ue(0);
    w.bit(false);
    w.bit(false);
    w.trailing_bits();
    nal_unit(NAL_PPS, &w.into_bytes(), out);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SliceKind {
    Idr,
    P,
    B,
}

/// Pictures kept in the buffer: distances from the current picture (nearest first) and whether the picture is referenced.
#[derive(Default)]
pub struct Rps {
    pub negative: Vec<(u32, bool)>,
    pub positive: Vec<(u32, bool)>,
}

pub struct SliceInfo<'a> {
    /// Number of the parameter set.
    pub set: u32,
    pub kind: SliceKind,
    pub qp: i32,
    pub poc: u32,
    pub rps: &'a Rps,
    pub sao: bool,
    pub col_from_l0: bool,
}

pub fn slice_header(w: &mut BitWriter, s: &SliceInfo<'_>) {
    w.bit(true);
    if s.kind == SliceKind::Idr {
        w.bit(false);
    }
    w.ue(s.set);
    w.ue(match s.kind {
        SliceKind::B => 0,
        SliceKind::P => 1,
        SliceKind::Idr => 2,
    });
    if s.kind != SliceKind::Idr {
        w.bits(u64::from(s.poc & 0xff), 8);
        w.bit(false);
        w.ue(s.rps.negative.len() as u32);
        w.ue(s.rps.positive.len() as u32);
        for list in [&s.rps.negative, &s.rps.positive] {
            let mut previous = 0;
            for &(distance, used) in list {
                w.ue(distance - previous - 1);
                w.bit(used);
                previous = distance;
            }
        }
    }
    if s.kind != SliceKind::Idr {
        w.bit(true);
    }
    if s.sao {
        w.bit(true);
        w.bit(true);
    }
    if s.kind != SliceKind::Idr {
        w.bit(false);
        if s.kind == SliceKind::B {
            w.bit(false);
        }
        if s.kind == SliceKind::B {
            w.bit(s.col_from_l0);
        }
        w.ue((5 - MAX_MERGE_CANDIDATES) as u32);
    }
    w.se(s.qp - 26);
    w.trailing_bits();
}
