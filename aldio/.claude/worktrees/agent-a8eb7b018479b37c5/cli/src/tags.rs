use std::{
    error::Error,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use aldio::{
    FileSource,
    tags::{self, Picture, Tag, TagEdit, TagKey, TagOptions, Tags},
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
    /// Picture that becomes the only one, as front cover
    #[arg(long, value_name = "FILE", conflicts_with = "remove_pictures")]
    picture: Option<PathBuf>,
    /// Remove all pictures
    #[arg(long)]
    remove_pictures: bool,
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

fn edit_of(args: &Args) -> Result<Option<TagEdit>, Box<dyn Error>> {
    let mut edit = TagEdit {
        is_clear: args.clear,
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
    let is_change = edit.is_clear || edit.pictures.is_some() || !edit.fields.is_empty();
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
    })
}
