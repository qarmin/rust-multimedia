//! The words of subtitles that also say how they are to look.

/// Without the marks of `SubRip` for slanted text and the like, and without the commands in braces that others add.
pub(crate) fn without_marks(text: &str) -> String {
    const MARKS: [&str; 5] = ["b", "i", "u", "s", "font"];
    let is_mark = |inside: &str| {
        let name = inside.trim_start_matches('/');
        let name = name.split_ascii_whitespace().next().unwrap_or_default();
        MARKS.iter().any(|mark| mark.eq_ignore_ascii_case(name))
    };
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['<', '{']) {
        let (before, found) = rest.split_at(at);
        plain.push_str(before);
        let (close, is_command) = if found.starts_with('{') {
            ('}', true)
        } else {
            ('>', false)
        };
        let inside = found.get(1..).and_then(|inside| inside.split_once(close));
        rest = match inside {
            Some((inside, after)) if is_command && inside.starts_with('\\') || !is_command && is_mark(inside) => after,
            _ => {
                plain.push_str(found.get(..1).unwrap_or_default());
                found.get(1..).unwrap_or_default()
            }
        };
    }
    plain.push_str(rest);
    plain
}

/// The text of an event of `SubStation` Alpha, without its commands in braces and what they draw.
pub(super) fn text_of_line(line: &str) -> Option<String> {
    /// Order, layer, style, name, three margins and effect.
    const FIELDS: usize = 8;
    let mut rest = line.splitn(FIELDS + 1, ',').nth(FIELDS)?;
    let mut plain = String::with_capacity(rest.len());
    let mut draws = false;
    loop {
        let commands = rest.find('{').and_then(|start| {
            let (inside, after) = rest.get(start + 1..)?.split_once('}')?;
            Some((start, inside, after))
        });
        let (shown, next) = commands.map_or((rest, None), |(start, inside, after)| {
            (rest.get(..start).unwrap_or_default(), Some((inside, after)))
        });
        if !draws {
            plain.push_str(&shown.replace("\\N", "\n").replace("\\n", " ").replace("\\h", "\u{a0}"));
        }
        let Some((inside, after)) = next else { break };
        draws = starts_drawing(inside).unwrap_or(draws);
        rest = after;
    }
    Some(plain.trim().to_owned())
}

/// Whether numbers of shapes follow instead of text, when these commands say something about it.
fn starts_drawing(commands: &str) -> Option<bool> {
    let scales = commands.split('\\').filter_map(|command| command.strip_prefix('p'));
    scales
        .filter_map(|scale| scale.trim().parse::<u32>().ok())
        .next_back()
        .map(|scale| scale > 0)
}

/// The text of a cue of `WebVTT`, without its tags and names of characters.
pub(crate) fn text_of_cue(cue: &str) -> String {
    const CHARACTERS: [(&str, &str); 6] = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&nbsp;", "\u{a0}"),
        ("&lrm;", "\u{200e}"),
        ("&rlm;", "\u{200f}"),
        ("&amp;", "&"),
    ];
    let mut plain = String::with_capacity(cue.len());
    let mut rest = cue;
    while let Some((before, tag)) = rest.split_once('<') {
        plain.push_str(before);
        rest = tag.split_once('>').map_or("", |(_, after)| after);
    }
    plain.push_str(rest);
    for (name, character) in CHARACTERS {
        plain = plain.replace(name, character);
    }
    plain.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_not_shown() {
        assert_eq!(without_marks("<i>a</i> <FONT color=\"red\">b</font>{\\an8}c"), "a bc");
        assert_eq!(without_marks("1 < 2 {x} <3 <br> <i"), "1 < 2 {x} <3 <br> <i");
    }

    #[test]
    fn lines_of_substation_lose_their_commands() {
        let text = |line: &str| text_of_line(&format!("7,0,Default,,0,0,0,,{line}"));
        assert_eq!(
            text("{\\an8\\i1}One, two{\\i0}\\Nthree\\hfour").as_deref(),
            Some("One, two\nthree\u{a0}four")
        );
        assert_eq!(text("{\\pos(1,2)\\p1}m 0 0 l 5 5{\\p0}after").as_deref(), Some("after"));
        assert_eq!(text("{\\p2}m 0 0 l 5 5").as_deref(), Some(""));
        assert_eq!(text("{\\pos(1,2)}a {open").as_deref(), Some("a {open"));
        assert_eq!(text_of_line("1,2,3"), None);
    }

    #[test]
    fn cues_lose_their_tags() {
        assert_eq!(text_of_cue("<v Ann>a &lt; b</v> <00:01.000>c<i"), "a < b c");
    }
}
