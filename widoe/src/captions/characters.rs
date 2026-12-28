//! Characters of CEA-608; the basic and the special ones are also in 47 CFR 15.119 (g).

/// In place of the first one of 0x30 and so on, behind 0x11.
const SPECIAL: [char; 16] = [
    '®', '°', '½', '¿', '™', '¢', '£', '♪', 'à', ' ', 'è', 'â', 'ê', 'î', 'ô', 'û',
];
/// From 0x20 on, behind 0x12: Spanish and French.
const EXTENDED_FIRST: [char; 32] = [
    'Á', 'É', 'Ó', 'Ú', 'Ü', 'ü', '\u{2018}', '¡', '*', '\u{2019}', '\u{2014}', '©', '℠', '•', '\u{201C}', '\u{201D}',
    'À', 'Â', 'Ç', 'È', 'Ê', 'Ë', 'ë', 'Î', 'Ï', 'ï', 'Ô', 'Ù', 'ù', 'Û', '«', '»',
];
/// From 0x20 on, behind 0x13: Portuguese, German and Danish.
const EXTENDED_SECOND: [char; 32] = [
    'Ã', 'ã', 'Í', 'Ì', 'ì', 'Ò', 'ò', 'Õ', 'õ', '{', '}', '\\', '^', '_', '|', '~', 'Ä', 'ä', 'Ö', 'ö', 'ß', '¥', '¤',
    '¦', 'Å', 'å', 'Ø', 'ø', '\u{250C}', '\u{2510}', '\u{2514}', '\u{2518}',
];

/// `None` for what is no character.
pub(super) fn basic(code: u8) -> Option<char> {
    Some(match code {
        0x2A => 'á',
        0x5C => 'é',
        0x5E => 'í',
        0x5F => 'ó',
        0x60 => 'ú',
        0x7B => 'ç',
        0x7C => '÷',
        0x7D => 'Ñ',
        0x7E => 'ñ',
        0x7F => '█',
        0x20..=0x7A => char::from(code),
        _ => return None,
    })
}

pub(super) fn special(code: u8) -> Option<char> {
    SPECIAL.get(usize::from(code.checked_sub(0x30)?)).copied()
}

pub(super) fn extended(is_second: bool, code: u8) -> Option<char> {
    let set = if is_second { &EXTENDED_SECOND } else { &EXTENDED_FIRST };
    set.get(usize::from(code.checked_sub(0x20)?)).copied()
}
