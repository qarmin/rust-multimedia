//! Damaged copies of one healthy file, and the list that names them.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{damage, kind::Kind};

pub const MANIFEST_NAME: &str = "manifest.json";
/// The damaged copies, so that the directory of a run keeps them apart from `fixed/` and `logs/`.
pub const DAMAGED_DIR: &str = "damaged";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub original: PathBuf,
    pub kind: Kind,
    pub seed: u64,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub file: PathBuf,
    pub damage: String,
    pub size: u64,
}

/// `Q.mp4` and `CUT60` give `Q-CUT60.mp4`.
pub fn copy_path(input: &Path, name: &str, directory: &Path) -> PathBuf {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let file = input.extension().map_or_else(
        || format!("{stem}-{name}"),
        |extension| format!("{stem}-{name}.{}", extension.to_string_lossy()),
    );
    directory.join(file)
}

/// Unknown names are an error, so a typo does not silently measure nothing.
pub fn select(only: &[String]) -> Result<Vec<&'static damage::Variant>, String> {
    if only.is_empty() {
        return Ok(damage::VARIANTS.iter().collect());
    }
    only.iter()
        .map(|name| damage::find(name).ok_or_else(|| format!("no damage named {name}, see `mmfix list`")))
        .collect()
}

pub fn write(input: &Path, kind: Kind, directory: &Path, seed: u64, only: &[String]) -> Result<Manifest, String> {
    let variants = select(only)?;
    let copies = directory.join(DAMAGED_DIR);
    fs::create_dir_all(&copies).map_err(|error| format!("{}: {error}", copies.display()))?;
    let original = fs::read(input).map_err(|error| format!("{}: {error}", input.display()))?;
    let mut entries = Vec::new();
    for variant in variants {
        let damaged = variant.damage.apply(&original, seed);
        let file = copy_path(input, variant.name, &copies);
        fs::write(&file, &damaged).map_err(|error| format!("{}: {error}", file.display()))?;
        entries.push(Entry {
            name: variant.name.to_owned(),
            file,
            damage: variant.damage.label(),
            size: damaged.len() as u64,
        });
    }
    let manifest = Manifest {
        original: input.to_path_buf(),
        kind,
        seed,
        entries,
    };
    let json = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    let path = directory.join(MANIFEST_NAME);
    fs::write(&path, json).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(manifest)
}

pub fn read(directory: &Path) -> Result<Manifest, String> {
    let path = directory.join(MANIFEST_NAME);
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_a_copy_keeps_the_extension() {
        assert_eq!(
            copy_path(Path::new("/v/Q.mp4"), "CUT60", Path::new("/o")),
            Path::new("/o/Q-CUT60.mp4")
        );
        assert_eq!(copy_path(Path::new("Q"), "FLIP", Path::new("o")), Path::new("o/Q-FLIP"));
    }

    #[test]
    fn a_typo_is_an_error() {
        assert_eq!(
            select(&["CUT60".to_owned(), "CUT61".to_owned()]).map(|found| found.len()),
            Err("no damage named CUT61, see `mmfix list`".to_owned())
        );
        assert_eq!(select(&["cut60".to_owned()]).map(|found| found.len()), Ok(1));
    }
}
