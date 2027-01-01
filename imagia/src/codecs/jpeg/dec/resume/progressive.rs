//! Progressive files with damage in the middle. Nearly every scan is still whole, and the damaged one ends at a marker, so what follows the damage is counted from its end. A refinement scan falls back into step by itself: once the place in the data and in the picture are right together, they stay so.

mod band;
mod dc;
mod evidence;
mod places;
mod refine;

use core::{cell::Cell, ops::Range};

use band::Band;
use dc::Dc;
use places::Grid;
use refine::Refinement;

use super::{
    super::{
        Bits, Class, Coefficients, Damage, Frame, Geometry, NATURAL_ORDER, Parser, Plane, Process, Scan as Header,
        band_mask, coefficients_of, decode_scan, empty_planes, read_header, zz,
    },
    EOI, MAX_QUANT, Scan, longest_by_far, runs_of_one_byte, unstuffed_until,
};
use crate::{Limits, prelude::*};

const DHT: u8 = 0xC4;
const SOS: u8 = 0xDA;
/// More scans than any script of an encoder.
const MOST_SCANS: usize = 100;
/// The last byte of a scan is filled up with at most so many bits.
const BITS_OF_PADDING: usize = 7;

/// The marker that ends the scan: one with a well formed segment, as damage leaves bytes that look like markers.
fn end_of_scan(data: &[u8], start: usize, components: usize) -> Option<usize> {
    (start..data.len().saturating_sub(1)).find(|&at| {
        if data[at] != 0xFF {
            return false;
        }
        let segment = || {
            let len = usize::from(u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]));
            data.get(at + 4..at + 2 + len)
        };
        match data[at + 1] {
            EOI => super::end_of_scan(data, at) == Some(at),
            DHT => segment().is_some_and(is_huffman_table),
            SOS => segment().is_some_and(|body| {
                let count = usize::from(body.first().copied().unwrap_or(0));
                (1..=components).contains(&count) && body.len() == 2 * count + 4
            }),
            _ => false,
        }
    })
}

fn is_huffman_table(mut body: &[u8]) -> bool {
    const COUNTS: usize = 16;
    /// The bits of the class and the slot that no table uses.
    const UNUSED: u8 = 0xEC;
    while let Some((head, rest)) = body.split_at_checked(1 + COUNTS) {
        let values = head[1..].iter().map(|&count| usize::from(count)).sum();
        let Some(next) = rest.get(values..).filter(|_| head[0] & UNUSED == 0) else {
            return false;
        };
        if next.is_empty() {
            return true;
        }
        body = next;
    }
    false
}

/// The scan as it is, and without its longest run of one byte when that stands out.
fn with_and_without_run(scan: Scan) -> Vec<Scan> {
    let without = longest_by_far(&runs_of_one_byte(&scan.bytes)).map(|(from, to)| Scan {
        bytes: [&scan.bytes[..from], &scan.bytes[to..]].concat(),
        unreadable: Vec::new(),
        has_end: scan.has_end,
    });
    core::iter::once(scan).chain(without).collect()
}

struct Picture<'a> {
    frame: &'a Frame,
    geo: &'a Geometry,
    widths: &'a [usize],
    planes: Vec<Plane>,
    quant: Vec<Option<[u16; 64]>>,
    /// Blocks of every component whose AC coefficients are not right.
    unknown: Vec<Option<Range<usize>>>,
    /// Blocks read while places are tried.
    tried: Cell<usize>,
}

impl<'a> Picture<'a> {
    fn first_dc(&self, header: &Header, parser: &Parser<'_>, scan: Scan) -> Option<Dc<'a>> {
        let tables: Option<Vec<_>> = (0..header.comps.len())
            .map(|k| parser.stream.table(Class::Dc, header.td[k], header.tables).ok())
            .collect();
        Dc::read(
            self.frame,
            self.geo,
            self.widths,
            header,
            &with_and_without_run(scan),
            &tables?,
        )
    }

    fn first_ac(&mut self, header: &Header, parser: &Parser<'_>, scan: &Scan) {
        let component = header.comps[0];
        let Ok(table) = parser.stream.table(Class::Ac, header.ta[0], header.tables) else {
            return;
        };
        let grid = Grid::new(self.frame, self.geo, self.widths, header);
        let band = Band {
            scan,
            table: &table,
            quant: self.quant[component].unwrap_or([1; 64]),
            from: header.ss,
            to: header.se,
            low_bit: header.al,
        };
        let blocks = band.blocks(places::MOST_TIMES * grid.len());
        let plane = &mut self.planes[component];
        let parts = places::kept(&blocks, plane, &grid, scan.has_end);
        if let [front, tail] = parts[..]
            && front.count < tail.to
        {
            self.unknown[component] = Some(front.count..tail.to);
        }
        for part in parts {
            for n in 0..part.count {
                let place = grid.at(part.to + n);
                for &(k, value) in blocks.of(part.from + n) {
                    plane.blocks[place][zz(k.into())] = value;
                    plane.ac_nonzero[place] |= 1 << k;
                }
            }
        }
    }

    /// Whether the scan has no sign of damage. What it gave up to one stays.
    fn read(&mut self, header: &Header, parser: &Parser<'_>, scan: &Scan) -> bool {
        let mut stuffed = Vec::with_capacity(scan.bytes.len());
        for &byte in &scan.bytes {
            stuffed.push(byte);
            if byte == 0xFF {
                stuffed.push(0);
            }
        }
        let mut bits = Bits::new(&stuffed, 0, Damage::Reject);
        // not the blocks that are read from behind the end of the data
        let failed_row = Cell::new(None);
        decode_scan(
            self.frame,
            self.geo,
            &parser.stream,
            header,
            self.widths,
            &mut self.planes,
            &mut bits,
            Some(&failed_row),
        )
        .and_then(|()| bits.check_interval_end())
        .is_ok()
    }

    /// Whether all of the scan was read.
    fn refine_ac(&mut self, header: &Header, parser: &Parser<'_>, scan: &Scan) -> bool {
        let component = header.comps[0];
        let Ok(table) = parser.stream.table(Class::Ac, header.ta[0], header.tables) else {
            return false;
        };
        let refinement = Refinement {
            scan,
            table: &table,
            grid: &Grid::new(self.frame, self.geo, self.widths, header),
            from: header.ss,
            to: header.se,
            low_bit: header.al,
            tried: &self.tried,
        };
        let unknown = refinement.read(&mut self.planes[component], self.unknown[component].as_ref());
        let is_whole = unknown.is_none();
        if let (Some(now), Some(before)) = (&unknown, &self.unknown[component]) {
            // the scan before was taken for right a little too long
            for n in now.start..before.start {
                let at = refinement.grid.at(n);
                self.planes[component].blocks[at][1..].fill(0);
                self.planes[component].ac_nonzero[at] = 0;
            }
        }
        self.unknown[component] = match (unknown, self.unknown[component].take()) {
            (Some(now), Some(before)) => Some(now.start..now.end.max(before.end)),
            (now, before) => now.or(before),
        };
        is_whole
    }

    /// Takes back what a first scan gave.
    fn forget(&mut self, header: &Header) {
        for &component in &header.comps {
            let plane = &mut self.planes[component];
            let band = band_mask(header.ss, header.se);
            for (block, known) in plane.blocks.iter_mut().zip(&mut plane.ac_nonzero) {
                block[header.ss..=header.se].fill(0);
                *known &= !band;
            }
        }
    }
}

/// What was read of every coefficient of a component: the lowest bit, when there is any.
type Precision = [Option<u32>; 64];

/// The last scan that had signs of damage, and its components as they were before.
struct Flawed {
    header: Header,
    before: Vec<Component>,
    /// What was read of them with it.
    after: Vec<Precision>,
}

struct Component {
    plane: Plane,
    precision: Precision,
    unknown: Option<Range<usize>>,
}

impl Flawed {
    /// Duplicated data can hold the same scan once more, which then takes the place of this one.
    fn is_replaced(&self, header: &Header, precision: &[Precision]) -> bool {
        let fields = |h: &Header| (h.ss, h.se, h.ah, h.al);
        let is_last = |(&component, after): (&usize, &Precision)| precision[component] == *after;
        self.header.comps == header.comps
            && fields(&self.header) == fields(header)
            && header.comps.iter().zip(&self.after).all(is_last)
    }
}

fn is_valid(header: &Header) -> bool {
    const MOST_LOW_BIT: u32 = 13;
    let is_band = match header.ss {
        0 => header.se == 0,
        from => from <= header.se && header.se < 64 && header.comps.len() == 1,
    };
    is_band && header.al <= MOST_LOW_BIT && (header.ah == 0 || header.ah == header.al + 1)
}

/// The coefficients of a damaged progressive file, `None` when it is of another kind.
pub(super) fn resumed(data: &[u8], limits: &Limits) -> Option<Coefficients> {
    let (frame, mut parser, first) = read_header(data, true, None).ok()?;
    if frame.process != Process::Progressive || first.restart_interval != 0 {
        return None;
    }
    let geo = Geometry::of(&frame);
    let (planes, widths) = empty_planes(&frame, &geo, limits).ok()?;
    let count = frame.comps.len();
    let mut picture = Picture {
        frame: &frame,
        geo: &geo,
        widths: &widths,
        planes,
        quant: vec![None; count],
        unknown: vec![None; count],
        tried: Cell::new(0),
    };
    let mut precision: Vec<Precision> = vec![[None; 64]; count];
    let mut flawed: Option<Flawed> = None;
    let mut damaged_dc = None;
    let mut next = Some(first);
    for _ in 0..MOST_SCANS {
        let Some(header) = next else { break };
        let end = end_of_scan(data, header.start, count);
        parser.at = end.unwrap_or(data.len());
        if is_valid(&header) {
            if let Some(Flawed { header, before, .. }) =
                flawed.take_if(|flawed| flawed.is_replaced(&header, &precision))
            {
                for (&component, before) in header.comps.iter().zip(before) {
                    picture.planes[component] = before.plane;
                    picture.unknown[component] = before.unknown;
                    precision[component] = before.precision;
                }
            }
            let expected = (header.ah > 0).then_some(header.ah);
            let fits = header.comps.iter().all(|&component| {
                precision[component][header.ss..=header.se]
                    .iter()
                    .all(|&had| had == expected)
            });
            if fits {
                let before = header
                    .comps
                    .iter()
                    .map(|&component| Component {
                        plane: picture.planes[component].clone(),
                        precision: precision[component],
                        unknown: picture.unknown[component].clone(),
                    })
                    .collect();
                for &component in &header.comps {
                    let quant = picture.quant[component].get_or_insert(parser.stream.qt[frame.comps[component].tq]);
                    if quant.iter().any(|&step| step > MAX_QUANT) {
                        return None;
                    }
                    precision[component][header.ss..=header.se].fill(Some(header.al));
                }
                let scan = unstuffed_until(data, header.start, end);
                let is_whole = if header.ss > 0 && header.ah > 0 {
                    picture.refine_ac(&header, &parser, &scan)
                } else {
                    picture.read(&header, &parser, &scan)
                };
                if header.ss == 0 && header.ah == 0 {
                    damaged_dc = None;
                }
                if !is_whole && header.ah == 0 {
                    picture.forget(&header);
                    if header.ss == 0 {
                        damaged_dc = picture.first_dc(&header, &parser, scan);
                    } else {
                        picture.first_ac(&header, &parser, &scan);
                    }
                }
                if !is_whole {
                    let after = header.comps.iter().map(|&component| precision[component]).collect();
                    flawed = Some(Flawed { header, before, after });
                }
            }
        }
        next = parser.next_scan_lenient(&frame);
    }
    if let Some(dc) = damaged_dc {
        dc.write(&mut picture.planes, &picture.quant);
    }
    Some(coefficients_of(&frame, &geo, picture.planes, &picture.quant, &widths))
}

fn natural(plane: &Plane, place: usize) -> [i16; 64] {
    let mut block = [0; 64];
    for (k, &value) in plane.blocks[place].iter().enumerate() {
        block[NATURAL_ORDER[k]] = value;
    }
    block
}
