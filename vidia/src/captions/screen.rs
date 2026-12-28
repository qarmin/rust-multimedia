//! What the commands of a channel of CEA-608 put on the screen, by 47 CFR 15.119.

use super::characters::{basic, extended, special};

const ROWS: usize = 15;
const COLUMNS: usize = 32;
/// Set in commands for the second channel of a field.
const SECOND_CHANNEL: u8 = 1 << 3;
/// Columns between two places at which a row can be told to begin.
const INDENT: usize = 4;

/// A text that was shown, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Shown {
    pub(super) start: f64,
    pub(super) end: f64,
    pub(super) text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Nothing was said yet, or the text is not for the picture.
    Ignored,
    /// Written where nobody sees it, then shown at once.
    PopOn,
    /// Lines that move up. Only the lowest one is kept here, as the others were shown already.
    RollUp,
    PaintOn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    PopOn,
    Backspace,
    DeleteToEnd,
    RollUp,
    PaintOn,
    Text,
    EraseShown,
    CarriageReturn,
    EraseHidden,
    ShowHidden,
}

impl Command {
    const fn of(code: u8) -> Option<Self> {
        Some(match code {
            0x20 => Self::PopOn,
            0x21 => Self::Backspace,
            0x24 => Self::DeleteToEnd,
            0x25..=0x27 => Self::RollUp,
            0x29 => Self::PaintOn,
            0x2A | 0x2B => Self::Text,
            0x2C => Self::EraseShown,
            0x2D => Self::CarriageReturn,
            0x2E => Self::EraseHidden,
            0x2F => Self::ShowHidden,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Default)]
struct Memory([[Option<char>; COLUMNS]; ROWS]);

impl Memory {
    fn put(&mut self, (row, column): (usize, usize), character: Option<char>) {
        if let Some(place) = self.0.get_mut(row).and_then(|row| row.get_mut(column)) {
            *place = character;
        }
    }

    fn delete_from(&mut self, (row, column): (usize, usize)) {
        let row = self.0.get_mut(row).and_then(|row| row.get_mut(column..));
        row.unwrap_or_default().fill(None);
    }

    /// The rows with text, without the spaces around it.
    fn text(&self) -> String {
        let rows = self.0.iter().map(|row| {
            let row: String = row.iter().map(|character| character.unwrap_or(' ')).collect();
            row.trim().to_owned()
        });
        rows.filter(|row| !row.is_empty()).collect::<Vec<_>>().join("\n")
    }
}

#[derive(Debug)]
pub(super) struct Screen {
    is_second_channel: bool,
    /// Text belongs to the channel of the last command.
    is_ours: bool,
    mode: Mode,
    visible: Memory,
    hidden: Memory,
    /// Row and column of the next character. Behind a full row it replaces the last one there.
    cursor: (usize, usize),
    /// When the visible text appeared.
    since: Option<f64>,
    /// Commands are sent twice, as a damaged one would do harm.
    last_command: Option<[u8; 2]>,
    shown: Vec<Shown>,
}

/// The byte without its parity, which is odd, `None` when it is wrong.
fn checked(byte: u8) -> Option<u8> {
    (byte.count_ones() % 2 == 1).then_some(byte & 0x7F)
}

/// The row that a command for the place of the next text names.
fn row_of(group: u8, is_lower: bool) -> usize {
    let upper = match group {
        // has only one
        0x10 => return 10,
        0x11 => 0,
        0x12 => 2,
        0x13 => 11,
        0x14 => 13,
        0x15 => 4,
        0x16 => 6,
        _ => 8,
    };
    upper + usize::from(is_lower)
}

impl Screen {
    pub(super) fn new(is_second_channel: bool) -> Self {
        Self {
            is_second_channel,
            is_ours: false,
            mode: Mode::Ignored,
            visible: Memory::default(),
            hidden: Memory::default(),
            cursor: (ROWS - 1, 0),
            since: None,
            last_command: None,
            shown: Vec::new(),
        }
    }

    /// Two bytes of the field, at the time of their picture.
    pub(super) fn take(&mut self, pair: [u8; 2], now: f64) {
        let [first, second] = pair.map(checked);
        match (first, second) {
            // begins or goes on with data about the program, which ends at the next command
            (Some(0x01..=0x0F), _) => self.is_ours = false,
            (Some(first @ 0x10..=0x1F), Some(second)) => {
                if self.last_command.take() == Some([first, second]) {
                    return;
                }
                self.last_command = Some([first, second]);
                self.is_ours = (first & SECOND_CHANNEL != 0) == self.is_second_channel;
                if self.is_ours {
                    self.command(first & !SECOND_CHANNEL, second, now);
                }
            }
            // a damaged command comes once more, and zeros fill the time between texts
            (Some(0x10..=0x1F), None) | (Some(0), Some(0)) => {}
            // may have been a command, whose second byte is no letter
            (None, _) => self.last_command = None,
            _ => {
                self.last_command = None;
                if self.is_ours {
                    for character in [first, second].into_iter().flatten().filter_map(basic) {
                        self.write(character, now);
                    }
                }
            }
        }
    }

    /// What was shown, with an end for what still is.
    pub(super) fn finish(mut self, end: f64) -> Vec<Shown> {
        self.end_visible(end);
        self.shown
    }

    fn command(&mut self, group: u8, code: u8, now: f64) {
        match (group, code) {
            (_, 0x40..=0x7F) => self.go_to(group, code),
            // another colour or style, which takes the room of a space
            (0x11, 0x20..=0x2F) => self.write(' ', now),
            (0x11, 0x30..=0x3F) => {
                if let Some(character) = special(code) {
                    self.write(character, now);
                }
            }
            // stands behind a similar one of the basic characters, for decoders that know no others
            (0x12 | 0x13, 0x20..=0x3F) => {
                if let Some(character) = extended(group == 0x13, code) {
                    self.step_back();
                    self.write(character, now);
                }
            }
            (0x17, 0x21..=0x23) => {
                self.cursor.1 = (self.cursor.1 + usize::from(code - 0x20)).min(COLUMNS - 1);
            }
            // the second field has a group of its own for the same
            (0x14 | 0x15, _) => {
                if let Some(command) = Command::of(code) {
                    self.obey(command, now);
                }
            }
            _ => {}
        }
    }

    fn go_to(&mut self, group: u8, code: u8) {
        const IS_LOWER: u8 = 1 << 5;
        const IS_INDENT: u8 = 1 << 4;
        if self.mode != Mode::RollUp {
            self.cursor.0 = row_of(group, code & IS_LOWER != 0);
        }
        self.cursor.1 = if code & IS_INDENT != 0 {
            usize::from(code >> 1 & 7) * INDENT
        } else {
            0
        };
    }

    fn obey(&mut self, command: Command, now: f64) {
        match command {
            Command::PopOn => {
                self.leave_roll_up(now);
                self.mode = Mode::PopOn;
            }
            Command::PaintOn => {
                self.leave_roll_up(now);
                self.mode = Mode::PaintOn;
            }
            Command::Text => {
                self.leave_roll_up(now);
                self.mode = Mode::Ignored;
            }
            Command::RollUp => {
                if self.mode != Mode::RollUp {
                    self.end_visible(now);
                    self.visible = Memory::default();
                    self.hidden = Memory::default();
                    self.cursor = (ROWS - 1, 0);
                    self.mode = Mode::RollUp;
                }
            }
            Command::CarriageReturn => {
                if self.mode == Mode::RollUp {
                    self.end_visible(now);
                    self.visible = Memory::default();
                    self.cursor.1 = 0;
                }
            }
            Command::EraseShown => {
                self.end_visible(now);
                self.visible = Memory::default();
            }
            Command::EraseHidden => self.hidden = Memory::default(),
            Command::ShowHidden => {
                self.end_visible(now);
                std::mem::swap(&mut self.visible, &mut self.hidden);
                self.mode = Mode::PopOn;
                self.since = (!self.visible.text().is_empty()).then_some(now);
            }
            Command::Backspace => self.step_back(),
            Command::DeleteToEnd => {
                let cursor = self.cursor;
                if let Some(memory) = self.written() {
                    memory.delete_from(cursor);
                }
            }
        }
    }

    /// Where text goes to.
    const fn written(&mut self) -> Option<&mut Memory> {
        match self.mode {
            Mode::Ignored => None,
            Mode::PopOn => Some(&mut self.hidden),
            Mode::RollUp | Mode::PaintOn => Some(&mut self.visible),
        }
    }

    fn write(&mut self, character: char, now: f64) {
        let (row, column) = self.cursor;
        let column = column.min(COLUMNS - 1);
        let Some(memory) = self.written() else { return };
        memory.put((row, column), Some(character));
        self.cursor.1 = column + 1;
        if matches!(self.mode, Mode::RollUp | Mode::PaintOn) && character != ' ' {
            self.since.get_or_insert(now);
        }
    }

    fn step_back(&mut self) {
        self.cursor.1 = self.cursor.1.saturating_sub(1);
        let cursor = self.cursor;
        if let Some(memory) = self.written() {
            memory.put(cursor, None);
        }
    }

    fn leave_roll_up(&mut self, now: f64) {
        if self.mode == Mode::RollUp {
            self.end_visible(now);
            self.visible = Memory::default();
        }
    }

    fn end_visible(&mut self, now: f64) {
        let Some(start) = self.since.take() else { return };
        let text = self.visible.text();
        if !text.is_empty() {
            self.shown.push(Shown { start, end: now, text });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POP_ON: [u8; 2] = [0x14, 0x20];
    const ROLL_UP: [u8; 2] = [0x14, 0x26];
    const PAINT_ON: [u8; 2] = [0x14, 0x29];
    const ERASE: [u8; 2] = [0x14, 0x2C];
    const RETURN: [u8; 2] = [0x14, 0x2D];
    const ERASE_HIDDEN: [u8; 2] = [0x14, 0x2E];
    const SHOW: [u8; 2] = [0x14, 0x2F];

    struct Sender {
        screen: Screen,
        now: f64,
    }

    impl Sender {
        fn new(is_second_channel: bool) -> Self {
            Self {
                screen: Screen::new(is_second_channel),
                now: 0.0,
            }
        }

        fn send(&mut self, pair: [u8; 2]) {
            let with_parity = |byte: u8| byte | u8::from(byte.count_ones().is_multiple_of(2)) << 7;
            self.screen.take(pair.map(with_parity), self.now);
            self.now += 1.0;
        }

        fn text(&mut self, text: &str) {
            for pair in text.as_bytes().chunks(2) {
                self.send([pair[0], pair.get(1).copied().unwrap_or(0)]);
            }
        }

        fn finish(self) -> Vec<(f64, f64, String)> {
            let shown = self.screen.finish(self.now);
            shown
                .into_iter()
                .map(|shown| (shown.start, shown.end, shown.text))
                .collect()
        }
    }

    #[test]
    fn text_pops_on_at_once() {
        let mut sender = Sender::new(false);
        // times 0 to 2, and the repeated command does nothing
        for pair in [POP_ON, POP_ON, ERASE_HIDDEN] {
            sender.send(pair);
        }
        // row 14 from column 4 on, then row 15
        sender.send([0x14, 0x52]);
        sender.text("Hell");
        sender.send([0x14, 0x70]);
        sender.text("yo");
        sender.send(SHOW);
        sender.send(SHOW);
        sender.send(ERASE);
        assert_eq!(sender.finish(), [(8.0, 10.0, "Hell\nyo".to_owned())]);
    }

    #[test]
    fn every_line_that_rolls_up_is_shown_once() {
        let mut sender = Sender::new(false);
        for pair in [ROLL_UP, RETURN] {
            sender.send(pair);
        }
        sender.text("ab");
        for pair in [ROLL_UP, RETURN, [0x14, 0x70]] {
            sender.send(pair);
        }
        sender.text("cd");
        assert_eq!(
            sender.finish(),
            [(2.0, 4.0, "ab".to_owned()), (6.0, 7.0, "cd".to_owned())]
        );
    }

    #[test]
    fn other_channels_and_data_are_left_out() {
        let send = |is_second_channel: bool| {
            let mut sender = Sender::new(is_second_channel);
            sender.send(PAINT_ON);
            sender.send([0x14, 0x50]);
            sender.text("ab");
            sender.send([0x1C, 0x29]);
            sender.text("xy");
            sender.send([0x01, 0x03]);
            sender.text("no");
            sender.send([0x14, 0x70]);
            sender.text("cd");
            let shown = sender.finish();
            shown.into_iter().map(|(_, _, text)| text).collect::<Vec<_>>()
        };
        assert_eq!(send(false), ["ab\ncd"]);
        assert_eq!(send(true), ["xy"]);
    }

    #[test]
    fn letters_can_be_replaced() {
        let mut sender = Sender::new(false);
        sender.send(PAINT_ON);
        sender.text("Ue");
        // back, then a U with dots in place of the letter before it
        sender.send([0x14, 0x21]);
        sender.send([0x12, 0x24]);
        sender.send([0x11, 0x37]);
        sender.text("*");
        assert_eq!(sender.finish()[0].2, "Ü♪á");
    }

    #[test]
    fn the_end_of_a_row_is_written_again() {
        let mut sender = Sender::new(false);
        sender.send(PAINT_ON);
        sender.text(&"a".repeat(COLUMNS));
        sender.text("Uc");
        sender.send([0x12, 0x24]);
        assert_eq!(sender.finish()[0].2, format!("{}Ü", "a".repeat(COLUMNS - 1)));
    }

    #[test]
    fn damaged_bytes_are_left_out() {
        let mut screen = Screen::new(false);
        // 0x14 comes with its parity, 0x29 with a wrong one
        screen.take([0x94, 0xA9], 0.0);
        screen.take([0x61, 0x61], 0.0);
        // PAINT_ON, a letter, then ERASE with a damaged first byte
        for (pair, time) in [([0x94, 0x29], 1.0), ([0x61, 0x80], 2.0), ([0x14, 0x2C], 3.0)] {
            screen.take(pair, time);
        }
        let shown = screen.finish(4.0);
        assert_eq!(shown.len(), 1);
        assert_eq!((shown[0].end, shown[0].text.as_str()), (4.0, "a"));
    }
}
