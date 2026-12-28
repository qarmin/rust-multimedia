//! What all kinds of tags have in common: fields that can be read, taken away and added. Everything else in a tag is kept as it is.

use super::{Chapter, Field, Picture, TagEdit, TagFormat, TagKey};
use crate::{control::Cancel, error::Result};

pub(super) trait TagStore {
    fn format(&self) -> TagFormat;

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>>;

    fn pictures(&self, cancel: &Cancel) -> Result<Vec<Picture>>;

    /// In the order of their times.
    fn chapters(&self, _cancel: &Cancel) -> Result<Vec<Chapter>> {
        Ok(Vec::new())
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()>;

    /// Adds a field that was removed before. Values that the kind cannot hold are left out.
    fn add(&mut self, key: &TagKey, values: &[String]);

    fn set_pictures(&mut self, pictures: &[Picture], cancel: &Cancel) -> Result<()>;

    /// Replaces all chapters by these, which are in the order of their times. Kinds without chapters leave them out.
    fn set_chapters(&mut self, _chapters: &[Chapter], _cancel: &Cancel) -> Result<()> {
        Ok(())
    }

    /// Removes also what is not understood.
    fn clear(&mut self);

    /// Whether the number and the total are one value, such as `3/12`.
    fn joins_totals(&self, _number: &TagKey) -> bool {
        true
    }
}

const PAIRS: [(TagKey, TagKey); 3] = [
    (TagKey::TrackNumber, TagKey::TrackTotal),
    (TagKey::DiscNumber, TagKey::DiscTotal),
    (TagKey::MovementNumber, TagKey::MovementTotal),
];

pub(super) fn apply(store: &mut dyn TagStore, edit: &TagEdit, cancel: &Cancel) -> Result<()> {
    if edit.is_clear {
        store.clear();
    }
    for (key, values) in &edit.fields {
        if !PAIRS.iter().any(|(number, total)| key == number || key == total) {
            store.remove(key, cancel)?;
            if !values.is_empty() {
                store.add(key, values);
            }
        }
    }
    for (number, total) in &PAIRS {
        apply_pair(store, edit, number, total, cancel)?;
    }
    if let Some(pictures) = &edit.pictures {
        store.set_pictures(pictures, cancel)?;
    }
    if let Some(chapters) = &edit.chapters {
        let mut chapters = chapters.clone();
        chapters.sort_by_key(|chapter| chapter.start);
        store.set_chapters(&chapters, cancel)?;
    }
    Ok(())
}

fn apply_pair(
    store: &mut dyn TagStore,
    edit: &TagEdit,
    number: &TagKey,
    total: &TagKey,
    cancel: &Cancel,
) -> Result<()> {
    let new = |key: &TagKey| edit.fields.iter().rev().find(|(edited, _)| edited == key);
    if new(number).is_none() && new(total).is_none() {
        return Ok(());
    }
    let old = store.fields(cancel)?;
    let value = |key: &TagKey| match new(key) {
        Some((_, values)) => values.first().cloned(),
        None => old
            .iter()
            .find(|field| field.key == *key)
            .map(|field| field.value.clone()),
    };
    let (first, second) = (value(number), value(total));
    store.remove(number, cancel)?;
    store.remove(total, cancel)?;
    if store.joins_totals(number) {
        let joined = match (first, second) {
            (None, None) => return Ok(()),
            (Some(first), None) => first,
            (first, Some(second)) => format!("{}/{second}", first.unwrap_or_else(|| "0".to_owned())),
        };
        store.add(number, &[joined]);
    } else {
        for (key, value) in [(number, first), (total, second)] {
            if let Some(value) = value {
                store.add(key, &[value]);
            }
        }
    }
    Ok(())
}

/// Adds a field, and a total that is written behind its number as one of its own.
pub(super) fn push_field(fields: &mut Vec<Field>, key: TagKey, name: &str, value: String) {
    let pair = PAIRS.iter().find(|(number, _)| key == *number);
    let mut field = |key: TagKey, value: String| {
        fields.push(Field {
            key,
            name: name.to_owned(),
            value,
        });
    };
    match (pair, value.split_once('/')) {
        (Some((_, total)), Some((first, second))) => {
            if !matches!(first.trim(), "" | "0") {
                field(key, first.trim().to_owned());
            }
            if !matches!(second.trim(), "" | "0") {
                field(total.clone(), second.trim().to_owned());
            }
        }
        _ => field(key, value),
    }
}

/// `3/12` as numbers; what is missing or no number is 0.
pub(super) fn split_pair(value: &str) -> (u16, u16) {
    let number = |text: &str| text.trim().parse().unwrap_or(0);
    let (first, second) = value.split_once('/').unwrap_or((value, ""));
    (number(first), number(second))
}
