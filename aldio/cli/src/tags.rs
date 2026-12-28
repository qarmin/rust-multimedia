use std::{
    error::Error,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use aldio::{
    FileSource,
    tags::{self, Chapter, Picture, Tag, TagEdit, TagKey, TagOptions, Tags},
};
use serde_json::{Value, json};

use crate::{
    check::problem_to_json,
    files::{self, Show},
    status::Status,
    stop,
};

/// Without any change the tags are only shown. Changes go into the files themselves; the sound stays as it is.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// New value of a field, such as `title=Name`; several of the same name give several values
    #[arg(long, value_name = "NAME=VALUE", value_parser = parse_field)]
    set: Vec<(TagKey, String)>,
    /// Field to remove
    #[arg(long, value_name = "NAME", value_parser = parse_key)]
    remove: Vec<TagKey>,
    /// Remove everything first, also what aldio does not understand
    #[arg(long)]
    clear: bool,
    /// Add the chunks `bext` and `iXML` of recorders to WAV for fields that belong there, such as `originator` or `scene`
    #[arg(long, requires = "set")]
    recorder_notes: bool,
    /// Picture that becomes the only one, as front cover
    #[arg(long, value_name = "FILE", conflicts_with = "remove_pictures")]
    picture: Option<PathBuf>,
    /// Remove all pictures
    #[arg(long)]
    remove_pictures: bool,
    /// File of text with the chapters that replace all others, each line made of a time such as `1:02:03.5` and a title, or a cue sheet (`.cue`)
    #[arg(long, value_name = "FILE", conflicts_with = "remove_chapters")]
    chapters: Option<PathBuf>,
    /// Remove all chapters
    #[arg(long)]
    remove_chapters: bool,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
}

fn parse_key(name: &str) -> Result<TagKey, String> {
    if name.is_empty() {
        return Err("the name is empty".to_owned());
    }
    name.parse().map_err(|error| match error {})
}

fn parse_field(text: &str) -> Result<(TagKey, String), String> {
    let (name, value) = text.split_once('=').ok_or("there is no = in it")?;
    Ok((parse_key(name)?, value.to_owned()))
}

fn parse_chapters(text: &str) -> Result<Vec<Chapter>, Box<dyn Error>> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let chapter = |line: &str| {
        let (time, title) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let start = parse_time(time).ok_or_else(|| format!("{line:?} does not begin with a time"))?;
        Ok(Chapter {
            start,
            end: None,
            title: title.trim().to_owned(),
        })
    };
    lines.map(chapter).collect()
}

pub(crate) fn is_cue_sheet(path: &Path) -> bool {
    const CUE_SHEET: &str = "cue";
    path.extension()
        .is_some_and(|ending| ending.eq_ignore_ascii_case(CUE_SHEET))
}

pub(crate) fn read_chapters(path: &Path) -> Result<Vec<Chapter>, Box<dyn Error>> {
    let data = fs::read(path).map_err(|error| format!("cannot read {path:?}: {error}"))?;
    if !is_cue_sheet(path) {
        return parse_chapters(&String::from_utf8(data).map_err(|error| format!("cannot read {path:?}: {error}"))?);
    }
    let chapters = tags::read_cue_sheet(&data, &stop::control().cancel)?;
    if chapters.is_empty() {
        return Err(format!("{path:?} tells no songs of a single file").into());
    }
    Ok(chapters)
}

/// Seconds, with minutes and hours in front of them if wanted.
fn parse_time(text: &str) -> Option<Duration> {
    let (larger, seconds) = text.rsplit_once(':').unwrap_or(("0", text));
    let mut minutes = 0_u64;
    for part in larger.split(':') {
        minutes = minutes.checked_mul(60)?.checked_add(part.parse().ok()?)?;
    }
    let seconds = Duration::try_from_secs_f64(seconds.parse().ok()?).ok()?;
    seconds.checked_add(Duration::from_secs(minutes.checked_mul(60)?))
}

fn edit_of(args: &Args) -> Result<Option<TagEdit>, Box<dyn Error>> {
    let mut edit = TagEdit {
        is_clear: args.clear,
        adds_recorder_notes: args.recorder_notes,
        ..TagEdit::default()
    };
    for key in &args.remove {
        edit = edit.remove(key.clone());
    }
    for (key, _) in &args.set {
        let same = args.set.iter().filter(|(other, _)| other == key);
        edit = edit.set_all(key.clone(), same.map(|(_, value)| value.clone()).collect());
    }
    if let Some(path) = &args.picture {
        let data = fs::read(path).map_err(|error| format!("cannot read {path:?}: {error}"))?;
        edit.pictures = Some(vec![Picture::front(data)]);
    } else if args.remove_pictures {
        edit.pictures = Some(Vec::new());
    }
    if let Some(path) = &args.chapters {
        edit.chapters = Some(read_chapters(path)?);
    } else if args.remove_chapters {
        edit.chapters = Some(Vec::new());
    }
    let is_change = edit.is_clear || edit.pictures.is_some() || edit.chapters.is_some() || !edit.fields.is_empty();
    Ok(is_change.then_some(edit))
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let edit = edit_of(args)?;
    let options = TagOptions {
        pictures: true,
        control: stop::control(),
    };
    files::for_each(&args.files, None, args.json, |path| {
        if let Some(edit) = &edit {
            tags::write_file(path, edit, &options.control)?;
        }
        tags::read(FileSource::open(path)?, &options)
    })
}

impl Show for Tags {
    fn status(&self) -> Status {
        if self.problems.is_empty() {
            Status::Good
        } else {
            Status::Damaged
        }
    }

    fn to_json(&self, path: &Path) -> Value {
        json!({
            "path": path,
            "tags": self.list.iter().map(tag_to_json).collect::<Vec<_>>(),
            "problems": self.problems.listed().iter().map(problem_to_json).collect::<Vec<_>>(),
        })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        let note = if self.list.is_empty() { " no tags" } else { "" };
        writeln!(out, "{}:{note}", path.display())?;
        for tag in &self.list {
            writeln!(out, "  {}", tag.format)?;
            for field in &tag.fields {
                writeln!(out, "    {} = {}", field.key, field.value)?;
            }
            for chapter in &tag.chapters {
                writeln!(
                    out,
                    "    chapter: {:.3} s, {}",
                    chapter.start.as_secs_f64(),
                    chapter.title
                )?;
            }
            for picture in &tag.pictures {
                writeln!(out, "    picture: {}, {} bytes", picture.mime, picture.data.len())?;
            }
        }
        for problem in self.problems.listed() {
            writeln!(out, "  {problem}")?;
        }
        Ok(())
    }
}

fn tag_to_json(tag: &Tag) -> Value {
    json!({
        "format": tag.format.to_string(),
        "fields": tag.fields.iter().map(|field| json!({
            "key": field.key.to_string(),
            "name": field.name,
            "value": field.value,
        })).collect::<Vec<_>>(),
        "pictures": tag.pictures.iter().map(|picture| json!({
            "kind": picture.kind,
            "mime": picture.mime,
            "description": picture.description,
            "bytes": picture.data.len(),
        })).collect::<Vec<_>>(),
        "chapters": tag.chapters.iter().map(|chapter| json!({
            "start": chapter.start.as_secs_f64(),
            "end": chapter.end.map(|end| end.as_secs_f64()),
            "title": chapter.title,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapters_are_read_from_lines() {
        let found = parse_chapters("0 First one\n\n1:02.5\tSecond\n1:00:00\n").unwrap();
        let found: Vec<_> = found
            .iter()
            .map(|chapter| (chapter.start.as_millis(), chapter.title.as_str()))
            .collect();
        assert_eq!(found, [(0, "First one"), (62_500, "Second"), (3_600_000, "")]);
        for text in ["title", "1:x title", "-1 title", ": title"] {
            assert!(parse_chapters(text).is_err(), "{text}");
        }
    }
}
