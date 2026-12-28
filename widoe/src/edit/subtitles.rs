//! Texts with times: out of the tracks of a file, for a track of their own in a new one, and as files of `SubRip`.

use std::time::Duration;

use crate::{
    containers::{
        convert::{MOST_TEXT, TextFormat, text_of, text_of_cue, without_marks},
        rewrite,
    },
    control::{Control, Stage, Unit},
    error::{Error, Result},
    format::ContainerFormat,
    limits::{Cancel, Limits},
    seconds::as_duration,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subtitle {
    pub start: Duration,
    pub end: Duration,
    /// Its lines.
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct SubtitleOptions {
    /// Number of the track, see [`Track::id`](crate::media::Track::id); the first one with text when it is `None`.
    pub track: Option<u32>,
    pub limits: Limits,
    pub control: Control,
}

/// A track that [`subtitles`] can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrack {
    /// See [`Track::id`](crate::media::Track::id).
    pub id: u32,
    /// Three letters of ISO 639-2, `None` when the file does not tell it.
    pub language: Option<String>,
    /// Empty when it has none.
    pub name: String,
}

/// All tracks of subtitles that are text.
pub fn subtitle_tracks(data: &[u8], limits: Limits, cancel: &Cancel) -> Result<Vec<SubtitleTrack>> {
    let demuxer = rewrite::open(data, limits, cancel)?;
    let ids = demuxer.info().tracks.iter().map(|track| track.id);
    let texts = ids.filter(|&id| {
        let format = demuxer.text_format(id);
        format.is_some_and(|format| format != TextFormat::Chapters)
    });
    let tracks = texts.map(|id| {
        let (language, name) = demuxer.label(id).into_texts();
        SubtitleTrack { id, language, name }
    });
    Ok(tracks.collect())
}

/// The words of a track of subtitles that are text, in MP4 or Matroska. Pictures of text, as on DVDs, are not supported.
pub fn subtitles(data: &[u8], options: &SubtitleOptions) -> Result<Vec<Subtitle>> {
    let control = &options.control;
    let mut demuxer = rewrite::open(data, options.limits, control.flag())?;
    let mut tracks = demuxer.info().tracks.iter();
    let chosen = tracks.find_map(|track| {
        let format = demuxer.text_format(track.id)?;
        let is_wanted = options.track.is_none_or(|wanted| wanted == track.id) && format != TextFormat::Chapters;
        is_wanted.then_some((track.id, track.time_base, format))
    });
    let (track, base, format) = chosen.ok_or_else(|| Error::Unsupported("a file without such subtitles".to_owned()))?;
    let meter = control.stage(Stage::Reading, Unit::Bytes, data.len() as u64, 1.0);
    let mut room = MOST_TEXT;
    // empty ones end the text before them
    let mut texts: Vec<(i64, Option<i64>, String)> = Vec::new();
    loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                meter.add(packet.data.len() as u64);
                if let Some(start) = packet.pts.filter(|_| packet.track == track) {
                    room = room.checked_sub(packet.data.len()).ok_or(Error::LimitExceeded {
                        what: "text of subtitles",
                        limit: MOST_TEXT as u64,
                    })?;
                    let text = text_of(&packet.data, format).unwrap_or_default();
                    texts.push((start, demuxer.last_details().end, text));
                }
            }
            Ok(None) => break,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {}
        }
        meter.check()?;
    }
    drop(meter);
    control.finish();
    texts.sort_by_key(|&(start, ..)| start);
    let next = texts.iter().skip(1).map(|&(start, ..)| Some(start)).chain([None]);
    let ends: Vec<_> = texts
        .iter()
        .zip(next)
        .map(|(&(_, end, _), next)| end.or(next))
        .collect();
    let subtitles = texts.into_iter().zip(ends).map(|((start, _, text), end)| {
        let start = as_duration(base.seconds(start));
        let end = end.map(|end| as_duration(base.seconds(end)));
        Subtitle {
            start,
            end: end.unwrap_or_else(|| start.saturating_add(LAST_SHOWN)),
            text: without_gaps(&text),
        }
    });
    let has_sense = |subtitle: &Subtitle| subtitle.start < subtitle.end && !subtitle.text.is_empty();
    Ok(subtitles.filter(has_sense).collect())
}

/// For the last text when nobody says how long.
const LAST_SHOWN: Duration = Duration::from_secs(5);

/// Without empty lines, which would end the text in a file of `SubRip`.
fn without_gaps(text: &str) -> String {
    let lines = text.lines().map(str::trim_end).filter(|line| !line.is_empty());
    lines.collect::<Vec<_>>().join("\n")
}

/// The subtitles as a file of `SubRip` (`.srt`).
pub fn to_srt(subtitles: &[Subtitle]) -> String {
    let numbered = (1..).zip(subtitles);
    let blocks = numbered.map(|(number, Subtitle { start, end, text })| {
        let (start, end) = (written_time(*start, ','), written_time(*end, ','));
        format!("{number}\n{start} --> {end}\n{text}\n")
    });
    blocks.collect::<Vec<_>>().join("\n")
}

fn written_time(time: Duration, mark: char) -> String {
    let seconds = time.as_secs();
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    let (seconds, thousandths) = (seconds % 60, time.subsec_millis());
    format!("{hours:02}:{minutes:02}:{seconds:02}{mark}{thousandths:03}")
}

/// The subtitles as a file of `WebVTT` (`.vtt`), without marks for slanted text and the like.
pub fn to_vtt(subtitles: &[Subtitle]) -> String {
    let blocks = subtitles.iter().map(|Subtitle { start, end, text }| {
        let (start, end) = (written_time(*start, '.'), written_time(*end, '.'));
        let text = without_marks(text).replace('&', "&amp;");
        let text = text.replace('<', "&lt;").replace('>', "&gt;");
        format!("\n{start} --> {end}\n{text}\n")
    });
    let blocks: Vec<_> = blocks.collect();
    format!("{WEBVTT}\n{}", blocks.concat())
}

/// What files of `WebVTT` begin with.
const WEBVTT: &str = "WEBVTT";

/// Reads a file of `SubRip` or `WebVTT` in rising order. What has no text or times that make no sense is left out.
pub fn from_srt(text: &str) -> Vec<Subtitle> {
    let is_web = text.trim_start_matches('\u{FEFF}').starts_with(WEBVTT);
    let mut lines = text.lines();
    let mut subtitles = Vec::new();
    while let Some(line) = lines.next() {
        let Some((start, end)) = line.split_once("-->") else {
            continue;
        };
        let words = lines.by_ref().map(str::trim_end);
        let words: Vec<_> = words.take_while(|line| !line.is_empty()).collect();
        let text = words.join("\n");
        let text = if is_web {
            without_gaps(&text_of_cue(&text))
        } else {
            text
        };
        if let Some((start, end)) = time_of_srt(start).zip(time_of_srt(end))
            && start < end
            && !text.is_empty()
        {
            subtitles.push(Subtitle { start, end, text });
        }
    }
    subtitles.sort_by_key(|subtitle| subtitle.start);
    subtitles
}

fn time_of_srt(text: &str) -> Option<Duration> {
    // some files have a place on the screen behind the end
    let text = text.split_whitespace().next()?;
    let (whole, thousandths) = text.split_once([',', '.'])?;
    let mut seconds = 0_u64;
    for part in whole.split(':') {
        seconds = seconds.checked_mul(60)?.checked_add(part.parse().ok()?)?;
    }
    let thousandths = thousandths
        .parse::<u64>()
        .ok()
        .filter(|&thousandths| thousandths < 1000)?;
    Duration::from_secs(seconds).checked_add(Duration::from_millis(thousandths))
}

/// Subtitles need a file that is made from nothing.
pub(crate) fn refuse_without_place(subtitles: &[Subtitle], new_container: Option<ContainerFormat>) -> Result<()> {
    if subtitles.is_empty() || new_container.is_some() {
        return Ok(());
    }
    Err(Error::Unsupported(
        "adding subtitles to a file that keeps its container".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subtitle(start: u64, end: u64, text: &str) -> Subtitle {
        Subtitle {
            start: Duration::from_millis(start),
            end: Duration::from_millis(end),
            text: text.to_owned(),
        }
    }

    #[test]
    fn subrip_comes_back_as_it_was() {
        let subtitles = [subtitle(1500, 2000, "a\nb"), subtitle(3_723_004, 3_724_000, "c")];
        let text = to_srt(&subtitles);
        assert_eq!(
            text,
            "1\n00:00:01,500 --> 00:00:02,000\na\nb\n\n2\n01:02:03,004 --> 01:02:04,000\nc\n"
        );
        assert_eq!(from_srt(&text), subtitles);
        assert_eq!(from_srt(&text.replace('\n', " \r\r\n")), subtitles);
    }

    #[test]
    fn gaps_do_not_end_a_text() {
        assert_eq!(without_gaps("a\r\n \r\n\nb \n"), "a\nb");
    }

    #[test]
    fn webvtt_comes_back_without_marks() {
        let text = to_vtt(&[subtitle(1500, 2000, "<i>a</i> < b\n& c")]);
        assert_eq!(text, "WEBVTT\n\n00:00:01.500 --> 00:00:02.000\na &lt; b\n&amp; c\n");
        assert_eq!(from_srt(&text), [subtitle(1500, 2000, "a < b\n& c")]);
        let short = "WEBVTT - x\n\nNOTE y\n\nid\n01:02.500 --> 01:03.000 align:left\n<v Ann>d";
        assert_eq!(from_srt(short), [subtitle(62_500, 63_000, "d")]);
        assert_eq!(to_vtt(&[]), "WEBVTT\n");
    }

    #[test]
    fn broken_subrip_is_left_out() {
        let text = "\u{FEFF}1\n00:00:05,000 --> 00:00:06,000 X1:40\nlate\n\n\
                    2\n00:00:03,000 --> 00:00:02,000\nbackwards\n\n\
                    3\n00:00:03,000 --> soon\nno end\n\n\
                    4\n00:00:03,000 --> 00:00:04,000\n\n\
                    00:00:01.250 --> 00:00:02.000\nearly";
        assert_eq!(
            from_srt(text),
            [subtitle(1250, 2000, "early"), subtitle(5000, 6000, "late")]
        );
    }
}
