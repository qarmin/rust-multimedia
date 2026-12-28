//! Coefficients: the packet has them by their place in the scan, for all blocks one after another (section 7.7).

use std::slice;

use super::header::TREES;
use crate::decoders::common::{bit_reader::BitReader, interrupt};

type Fault = &'static str;

pub(super) const COEFFICIENTS: usize = 64;
/// First tree of the coefficients from this place on.
const GROUPS: [(usize, usize); 5] = [(28, 64), (15, 48), (6, 32), (1, 16), (0, 0)];
/// Bits that the first step through a tree takes at once.
const SHORT_CODE: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    Token(u8),
    /// Place of both branches in the tree.
    Branch(u8),
}

/// A code for the tokens.
pub(super) struct Tree {
    /// Both branches of each node.
    branches: Vec<[Node; 2]>,
    /// Where the next bits lead to, and how many of them are used.
    short: Vec<(Node, u8)>,
}

impl Tree {
    /// `None` when it is larger than allowed.
    pub(super) fn read(bits: &mut BitReader<'_>) -> Option<Self> {
        let mut branches = Vec::new();
        let root = read_node(bits, &mut branches, &mut 0, 0)?;
        Some(Self::new(root, branches))
    }

    /// `codes` has the lengths of the codes and their tokens, from the code of zeros to that of ones.
    pub(super) fn of_codes(codes: &[(u8, u8)]) -> Self {
        let mut branches = Vec::new();
        let root = build_node(&mut codes.iter(), &mut branches, 0);
        Self::new(root, branches)
    }

    fn new(root: Node, branches: Vec<[Node; 2]>) -> Self {
        let short = (0..1_usize << SHORT_CODE).map(|code| {
            let (mut node, mut length) = (root, 0);
            while let Node::Branch(at) = node
                && u32::from(length) < SHORT_CODE
            {
                length += 1;
                node = branches[usize::from(at)][code >> (SHORT_CODE - u32::from(length)) & 1];
            }
            (node, length)
        });
        Self {
            short: short.collect(),
            branches,
        }
    }

    #[inline]
    fn token(&self, bits: &mut BitReader<'_>) -> u8 {
        let (mut node, length) = self.short[bits.peek(SHORT_CODE) as usize];
        bits.skip(u32::from(length));
        loop {
            match node {
                Node::Token(token) => return token,
                Node::Branch(at) => node = self.branches[usize::from(at)][usize::from(bits.flag())],
            }
        }
    }
}

fn read_node(bits: &mut BitReader<'_>, branches: &mut Vec<[Node; 2]>, tokens: &mut usize, depth: u32) -> Option<Node> {
    const MOST_TOKENS: usize = 32;
    const LONGEST_CODE: u32 = 32;
    const TOKEN_BITS: u32 = 5;
    if bits.flag() {
        *tokens += 1;
        return (*tokens <= MOST_TOKENS).then(|| Node::Token(bits.read(TOKEN_BITS) as u8));
    }
    // every branch needs a token of its own in the end
    if depth == LONGEST_CODE || branches.len() == MOST_TOKENS {
        return None;
    }
    let at = branches.len();
    branches.push([Node::Token(0); 2]);
    for side in 0..2 {
        branches[at][side] = read_node(bits, branches, tokens, depth + 1)?;
    }
    Some(Node::Branch(at as u8))
}

fn build_node(codes: &mut slice::Iter<'_, (u8, u8)>, branches: &mut Vec<[Node; 2]>, depth: u8) -> Node {
    match codes.as_slice().first() {
        Some(&(length, _)) if length > depth => {
            let at = branches.len();
            branches.push([Node::Token(0); 2]);
            for side in 0..2 {
                branches[at][side] = build_node(codes, branches, depth + 1);
            }
            Node::Branch(at as u8)
        }
        _ => Node::Token(codes.next().map_or(0, |&(_, token)| token)),
    }
}

/// What a token does to a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// No coefficients follow.
    End,
    Zeros(u8),
    /// A coefficient behind this many zeros.
    Value(u8, i16),
}

/// Reads what follows a token that is not the end of blocks.
fn read_step(bits: &mut BitReader<'_>, token: u8) -> Step {
    /// Tokens with one value: bits of its size and the smallest one.
    const SIZES: [(u32, i16); 10] = [
        (0, 3),
        (0, 4),
        (0, 5),
        (0, 6),
        (1, 7),
        (2, 9),
        (3, 13),
        (4, 21),
        (5, 37),
        (9, 69),
    ];
    let mut read = |count| bits.read(count);
    match token {
        0..=7 => Step::Zeros(read(3) as u8 + 1),
        8 => Step::Zeros(read(6) as u8 + 1),
        9 => Step::Value(0, 1),
        10 => Step::Value(0, -1),
        11 => Step::Value(0, 2),
        12 => Step::Value(0, -2),
        13..=22 => {
            let (size, smallest) = SIZES[usize::from(token - 13)];
            let is_negative = read(1) != 0;
            let value = read(size) as i16 + smallest;
            Step::Value(0, if is_negative { -value } else { value })
        }
        _ => {
            let is_negative = read(1) != 0;
            let (zeros, value) = match token {
                23..=27 => (token - 22, 1),
                28 => (6 + read(2) as u8, 1),
                29 => (10 + read(3) as u8, 1),
                30 => (1, 2 + read(1) as i16),
                _ => {
                    let value = 2 + read(1) as i16;
                    (2 + read(1) as u8, value)
                }
            };
            Step::Value(zeros, if is_negative { -value } else { value })
        }
    }
}

/// Number of blocks that a token ends, zero for all that are left.
fn read_run(bits: &mut BitReader<'_>, token: u8) -> usize {
    match token {
        0..=2 => usize::from(token) + 1,
        3 => 4 + bits.read(2) as usize,
        4 => 8 + bits.read(3) as usize,
        5 => 16 + bits.read(4) as usize,
        _ => bits.read(12) as usize,
    }
}

#[derive(Debug, Clone, Copy)]
enum Entry {
    /// Blocks that have no more coefficients.
    Ends(u32),
    Step(Step),
}

/// Steps of all blocks that have one at the same place of the scan, in the order of the blocks.
#[derive(Clone, Default)]
struct Queue {
    entries: Vec<Entry>,
    next: usize,
}

/// The tokens of a picture. Blocks take theirs in the order of the stream.
pub(super) struct Tokens(Vec<Queue>);

impl Tokens {
    /// For pictures without coded blocks.
    pub(super) const fn none() -> Self {
        Self(Vec::new())
    }

    /// `blocks` counts the coded ones of luma and chroma. What was read before a fault is kept.
    pub(super) fn read(bits: &mut BitReader<'_>, trees: &[Tree], blocks: [usize; 2]) -> (Self, Result<(), Fault>) {
        let mut queues = vec![Queue::default(); COEFFICIENTS];
        let result = read_queues(bits, trees, blocks, &mut queues);
        (Self(queues), result)
    }

    pub(super) fn next(&mut self, place: usize) -> Step {
        let queue = &mut self.0[place];
        match queue.entries.get_mut(queue.next) {
            None => Step::End,
            Some(Entry::Step(step)) => {
                queue.next += 1;
                *step
            }
            Some(Entry::Ends(count)) => {
                *count -= 1;
                if *count == 0 {
                    queue.next += 1;
                }
                Step::End
            }
        }
    }
}

fn read_queues(
    bits: &mut BitReader<'_>,
    trees: &[Tree],
    blocks: [usize; 2],
    queues: &mut [Queue],
) -> Result<(), Fault> {
    /// Tokens below end blocks.
    const FIRST_STEP: u8 = 7;
    /// Between two questions whether to stop.
    const TOKENS_AT_ONCE: usize = 1 << 16;
    let mut waiting = [[0; COEFFICIENTS + 1]; 2];
    let mut unfinished: usize = blocks.iter().sum();
    for (waiting, blocks) in waiting.iter_mut().zip(blocks) {
        waiting[0] = blocks;
    }
    let (mut choices, mut run) = ([0; 2], 0);
    for (place, queue) in queues.iter_mut().enumerate() {
        if place < 2 {
            choices = [(); 2].map(|()| bits.read(4) as usize);
        }
        let group = GROUPS
            .iter()
            .find(|(first, _)| place >= *first)
            .map_or(0, |&(_, tree)| tree);
        for (waiting, choice) in waiting.iter_mut().zip(choices) {
            let tree = &trees[(group + choice).min(TREES - 1)];
            let mut count = waiting[place];
            while count > 0 {
                if run > 0 {
                    let ended = run.min(count);
                    queue.entries.push(Entry::Ends(ended as u32));
                    run -= ended;
                    count -= ended;
                    unfinished -= ended;
                    continue;
                }
                if queue.entries.len().is_multiple_of(TOKENS_AT_ONCE) && interrupt::requested() {
                    return Err(interrupt::STOPPED);
                }
                let token = tree.token(bits);
                if token < FIRST_STEP {
                    run = match read_run(bits, token) {
                        0 => unfinished,
                        run => run,
                    };
                    continue;
                }
                let step = read_step(bits, token);
                let length = match step {
                    Step::End => 0,
                    Step::Zeros(zeros) => usize::from(zeros),
                    Step::Value(zeros, _) => usize::from(zeros) + 1,
                };
                let next = place + length;
                if next > COEFFICIENTS {
                    return Err("number of coefficients");
                }
                waiting[next] += 1;
                unfinished -= usize::from(next == COEFFICIENTS);
                count -= 1;
                queue.entries.push(Entry::Step(step));
            }
        }
        if bits.is_overread() {
            return Err("coefficients of a picture");
        }
    }
    if run > 0 {
        return Err("number of blocks without coefficients");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    #[test]
    fn tree_with_long_codes() {
        // tokens 0 to 11, each a bit longer than the one before
        let mut text = String::new();
        for token in 0..12 {
            write!(text, "01{token:05b}").unwrap();
        }
        text += "100000";
        text += &"0".repeat(8 - text.len() % 8);
        let data: Vec<u8> = text
            .as_bytes()
            .chunks(8)
            .map(|digits| digits.iter().fold(0, |byte, digit| byte << 1 | (digit - b'0')))
            .collect();
        let tree = Tree::read(&mut BitReader::new(&data)).unwrap();
        // eleven ones and a zero, then a zero
        let mut bits = BitReader::new(&[0xFF, 0b1110_0000]);
        assert_eq!(
            (tree.token(&mut bits), tree.token(&mut bits), bits.position()),
            (11, 0, 13)
        );
        assert!(Tree::read(&mut BitReader::new(&[0; 9])).is_none());
    }

    #[test]
    fn steps_carry_zeros_and_signs() {
        let step = |token, byte| read_step(&mut BitReader::new(&[byte, 0]), token);
        assert_eq!(step(7, 0b1110_0000), Step::Zeros(8));
        assert_eq!(step(22, 0b1000_0000), Step::Value(0, -69));
        assert_eq!(step(29, 0b0111_0000), Step::Value(17, 1));
        assert_eq!(step(31, 0b1110_0000), Step::Value(3, -3));
    }
}
