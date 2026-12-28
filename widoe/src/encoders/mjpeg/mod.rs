//! Motion JPEG: every packet is a baseline JPEG picture with Huffman tables of its own.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

mod blocks;
mod huffman;
mod levels;
mod tables;

use std::collections::VecDeque;

use blocks::{COEFFICIENTS, Coefficients, Layout, in_parts, transformed};
use huffman::{Symbols, Table};
use levels::Quantizer;
use tables::{QUANTIZATION, ZIGZAG};

use crate::encoders::common::{
    Codec, EncodedPacket, EncoderConfig, Frame, Quality, RateControl, Result, VideoEncoder, blocks::Block,
    check_sampled_frame, code_near_share,
};

const MARKER: u8 = 0xFF;
const BLOCK: usize = 8;
const END_OF_BLOCK: u8 = 0x00;
const ZERO_RUN_16: u8 = 0xF0;
const MAX_RUN: usize = 15;
struct BitWriter {
    bytes: Vec<u8>,
    accumulator: u32,
    bits: u32,
}

impl BitWriter {
    /// Writes behind `bytes`.
    const fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            accumulator: 0,
            bits: 0,
        }
    }

    fn put(&mut self, value: u16, length: u8) {
        if length == 0 {
            return;
        }
        self.accumulator = (self.accumulator << length) | (u32::from(value) & ((1 << length) - 1));
        self.bits += u32::from(length);
        while self.bits >= 8 {
            let byte = (self.accumulator >> (self.bits - 8)) as u8;
            self.bytes.push(byte);
            if byte == MARKER {
                self.bytes.push(0);
            }
            self.bits -= 8;
        }
    }

    /// Fills the byte up with ones.
    fn align(&mut self) {
        if self.bits > 0 {
            let pad = 8 - self.bits;
            self.put((1 << pad) - 1, pad as u8);
        }
    }

    /// Writes the marker behind restart interval `number`.
    fn restart(&mut self, number: usize) {
        const FIRST_RESTART: u8 = 0xD0;
        const RESTARTS: usize = 8;
        self.align();
        self.bytes
            .extend_from_slice(&[MARKER, FIRST_RESTART + (number % RESTARTS) as u8]);
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.bytes
    }
}

fn scaled(table: &[u8; 64], quality: u8) -> [u16; 64] {
    let quality = u32::from(quality);
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - quality * 2
    };
    table.map(|base| ((u32::from(base) * scale + 50) / 100).clamp(1, 255) as u16)
}

fn size_of(value: i32) -> u8 {
    (32 - value.unsigned_abs().leading_zeros()) as u8
}

fn magnitude_bits(value: i32, size: u8) -> u16 {
    (if value < 0 { value - 1 } else { value }) as u16 & ((1_u32 << size) - 1) as u16
}

/// The coefficients of one plane as symbols.
struct Component {
    dc: Table,
    ac: Table,
    predictor: i32,
}

impl Component {
    fn new(luma: bool) -> Self {
        let (dc, ac) = if luma {
            (Table::LumaDc, Table::LumaAc)
        } else {
            (Table::ChromaDc, Table::ChromaAc)
        };
        Self { dc, ac, predictor: 0 }
    }

    fn write_block(&mut self, out: &mut Symbols, levels: &Block) {
        let difference = levels[0] - self.predictor;
        self.predictor = levels[0];
        let size = size_of(difference);
        out.push(self.dc, size, (magnitude_bits(difference, size), size));
        let mut run = 0;
        for &place in &ZIGZAG[1..] {
            let value = levels[usize::from(place)];
            if value == 0 {
                run += 1;
                continue;
            }
            while run > MAX_RUN {
                out.push(self.ac, ZERO_RUN_16, (0, 0));
                run -= MAX_RUN + 1;
            }
            let size = size_of(value);
            out.push(self.ac, (run as u8) << 4 | size, (magnitude_bits(value, size), size));
            run = 0;
        }
        if run > 0 {
            out.push(self.ac, END_OF_BLOCK, (0, 0));
        }
    }
}

/// The symbols of all blocks, whose levels `levels` gives. Every row of macroblocks can be read without the others, so
/// that damage stays in one and decoders may share the work.
fn symbols_of(levels: &[Block], layout: Layout) -> Symbols {
    let mut symbols = Symbols::new();
    let mut luma = Component::new(true);
    let mut chroma = [Component::new(false), Component::new(false)];
    let in_row = layout.columns * layout.blocks();
    for (number, block) in levels.iter().enumerate() {
        if number > 0 && number.is_multiple_of(in_row) {
            symbols.restart();
            for component in chroma.iter_mut().chain([&mut luma]) {
                component.predictor = 0;
            }
        }
        let component = match layout.plane(number) {
            None => &mut luma,
            Some(plane) => &mut chroma[plane],
        };
        component.write_block(&mut symbols, block);
    }
    symbols
}

fn segment(out: &mut Vec<u8>, marker: u8, body: &[u8]) {
    out.extend_from_slice(&[MARKER, marker]);
    out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(body);
}

fn table_segment(out: &mut Vec<u8>, class_and_id: u8, lengths: &[u8; 16], values: &[u8]) {
    let mut body = vec![class_and_id];
    body.extend_from_slice(lengths);
    body.extend_from_slice(values);
    segment(out, 0xC4, &body);
}

pub struct MjpegEncoder {
    config: EncoderConfig,
    ready: VecDeque<EncodedPacket>,
    count: i64,
    rate: Option<RateControl>,
}

impl MjpegEncoder {
    pub fn new(config: EncoderConfig) -> Self {
        Self {
            config,
            ready: VecDeque::new(),
            count: 0,
            rate: RateControl::of(&config, 1.0),
        }
    }

    fn picture(&self, coefficients: &[Coefficients], quality: u8) -> Vec<u8> {
        let steps = scaled(&QUANTIZATION, quality);
        let mut out = vec![MARKER, 0xD8];
        segment(&mut out, 0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        let table_number = 0;
        let mut table = vec![table_number];
        table.extend(ZIGZAG.iter().map(|&position| steps[usize::from(position)] as u8));
        segment(&mut out, 0xDB, &table);
        let mut frame_header = vec![8];
        frame_header.extend_from_slice(&(self.config.height as u16).to_be_bytes());
        frame_header.extend_from_slice(&(self.config.width as u16).to_be_bytes());
        let layout = Layout::new(&self.config);
        let luma_factors = (layout.across << 4 | layout.down) as u8;
        frame_header.extend_from_slice(&[
            3,
            1,
            luma_factors,
            table_number,
            2,
            0x11,
            table_number,
            3,
            0x11,
            table_number,
        ]);
        segment(&mut out, 0xC0, &frame_header);
        // a restart interval is a row
        if layout.rows > 1 {
            segment(&mut out, 0xDD, &(layout.columns as u16).to_be_bytes());
        }
        self.symbols(coefficients, steps).write(&mut out, |out| {
            segment(out, 0xDA, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
        });
        out.extend_from_slice(&[MARKER, 0xD9]);
        out
    }

    /// The lengths of the codes for rounded levels tell which levels are worth their bits.
    fn symbols(&self, coefficients: &[Coefficients], steps: [u16; COEFFICIENTS]) -> Symbols {
        let quantizer = Quantizer::new(steps);
        let layout = Layout::new(&self.config);
        let mut levels = vec![[0; COEFFICIENTS]; coefficients.len()];
        let threads = self.config.threads;
        in_parts(&mut levels, threads, |first, part| {
            for (levels, block) in part.iter_mut().zip(&coefficients[first..]) {
                *levels = quantizer.rounded(block);
            }
        });
        let symbols = symbols_of(&levels, layout);
        let prices = [Table::LumaAc, Table::ChromaAc].map(|table| symbols.prices(table));
        in_parts(&mut levels, threads, |first, part| {
            for (number, levels) in (first..).zip(part) {
                let prices = &prices[usize::from(layout.plane(number).is_some())];
                *levels = quantizer.chosen(&coefficients[number], prices);
            }
        });
        symbols_of(&levels, layout)
    }
}

impl VideoEncoder for MjpegEncoder {
    fn codec(&self) -> Codec {
        Codec::Mjpeg
    }

    fn codec_config(&self) -> Vec<u8> {
        Vec::new()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        check_sampled_frame(frame, &self.config, self.config.sampling)?;
        let mut rate = self.rate.take();
        let coefficients = transformed(frame, &self.config);
        let code = |qp| self.picture(&coefficients, Quality::of_qp(qp).points());
        // every picture is a key picture here, so none has more than the usual share
        let data = code_near_share(&mut rate, self.config.rate.quality().qp(), 1, false, code, Vec::len);
        self.rate = rate;
        if let Some(rate) = &mut self.rate {
            rate.update(data.len(), true);
        }
        self.ready.push_back(EncodedPacket {
            pts: self.count,
            dts: self.count,
            key: true,
            data,
        });
        self.count += 1;
        Ok(())
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_begin_at_a_byte_and_count_to_eight() {
        let mut bits = BitWriter::new(Vec::new());
        bits.put(0b101, 3);
        bits.restart(0);
        bits.put(0xFF, 8);
        bits.restart(9);
        assert_eq!(bits.finish(), [0b1011_1111, 0xFF, 0xD0, 0xFF, 0, 0xFF, 0xD1]);
    }

    #[test]
    fn every_row_starts_anew() {
        let mut block = [0; COEFFICIENTS];
        block[0] = 5;
        let layout = Layout::new(&EncoderConfig::new(32, 32, 25));
        let levels = vec![block; 4 * layout.blocks()];
        let mut data = Vec::new();
        symbols_of(&levels, layout).write(&mut data, |_| {});
        let marker = data.windows(2).position(|pair| pair == [MARKER, 0xD0]).unwrap();
        let (first, second) = (&data[..marker], &data[marker + 2..]);
        assert!(!second.is_empty() && first.ends_with(second));
    }
}
