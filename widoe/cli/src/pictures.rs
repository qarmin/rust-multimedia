use std::{
    error::Error,
    ffi::OsStr,
    fs,
    io::Write,
    num::NonZero,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use clap::ValueEnum;
use imagia::{Encode, Image, Subsampling};
use widoe::{
    Control, Existing, MappedFile, NewFile, Stage, Threads, Unit,
    encode::Quality,
    pictures::{Accuracy, Moments, PictureOptions, PictureSize, SheetOptions, contact_sheet, pictures},
};

use crate::{
    cropping::parse_size,
    shared::{ReplaceArgs, ThreadArgs, parse_time},
    watch::Watch,
    with_causes,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum Format {
    Jpg,
    Png,
    Ppm,
}

impl Format {
    fn of_path(path: &Path) -> Option<Self> {
        let extension = path.extension().and_then(OsStr::to_str)?.to_ascii_lowercase();
        Self::from_str(if extension == "jpeg" { "jpg" } else { &extension }, true).ok()
    }

    const fn extension(self) -> &'static str {
        match self {
            Self::Jpg => "jpg",
            Self::Png => "png",
            Self::Ppm => "ppm",
        }
    }
}

/// Columns and rows, as in `5x4`.
#[derive(Debug, Clone, Copy)]
struct Grid(NonZero<u16>, NonZero<u16>);

fn parse_grid(text: &str) -> Result<Grid, String> {
    let parse = |part: &str| part.parse().map_err(|error| format!("{part:?}: {error}"));
    let (columns, rows) = text.split_once('x').ok_or("columns and rows look like 5x4")?;
    Ok(Grid(parse(columns)?, parse(rows)?))
}

/// Pictures of videos as files, all of a video in one pass. Exit code 1 when some of them are lost.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Directory for the pictures, which are called after the video and their number
    #[arg(long, short, default_value = ".")]
    output: PathBuf,
    /// So many pictures spread evenly over the video
    #[arg(long, short = 'n', default_value_t = 10)]
    count: usize,
    /// Pictures shown at these times in seconds
    #[arg(long, value_delimiter = ',', value_parser = parse_time, conflicts_with_all = ["count", "keys", "sheet"])]
    at: Option<Vec<Duration>>,
    /// All pictures that can be decoded without others, at least this many seconds apart
    #[arg(long, value_name = "TIME", value_parser = parse_time, num_args = 0..=1, default_missing_value = "0", conflicts_with_all = ["count", "sheet"])]
    keys: Option<Duration>,
    /// One picture for each video with so many columns and rows of small ones
    #[arg(long, value_name = "COLUMNSxROWS", value_parser = parse_grid, conflicts_with = "count")]
    sheet: Option<Grid>,
    /// Take the key picture before each time instead, which is much faster
    #[arg(long)]
    rough: bool,
    /// Largest picture or sheet, as in 1280x720; `320x` leaves the height open
    #[arg(long, value_parser = parse_size)]
    within: Option<PictureSize>,
    #[arg(long, value_enum, default_value_t = Format::Jpg)]
    format: Format,
    /// Of JPEG files, 1 to 100
    #[arg(long, default_value = "85")]
    quality: Quality,
    #[command(flatten)]
    replace: ReplaceArgs,
    #[command(flatten)]
    threads: ThreadArgs,
}

/// Writes a picture in the format that the extension tells, PNG when it tells none.
pub(crate) fn write(path: &Path, image: &Image, quality: u8, existing: Existing) -> Result<(), Box<dyn Error>> {
    let mut file = NewFile::create(path, existing)?;
    let encoding = match Format::of_path(path) {
        Some(Format::Ppm) => {
            write!(file, "P6\n{} {}\n255\n", image.width(), image.height())?;
            file.write_all(image.as_u8().ok_or("the picture is not 8 bit")?)?;
            return Ok(file.commit()?);
        }
        Some(Format::Jpg) => Encode::Jpeg {
            quality,
            subsampling: Subsampling::S420,
        },
        Some(Format::Png) | None => Encode::Png,
    };
    file.write_all(&image.encode(encoding)?)?;
    Ok(file.commit()?)
}

impl Args {
    fn moments(&self) -> Moments {
        match (&self.at, self.keys) {
            (Some(times), _) => Moments::At(times.clone()),
            (None, Some(apart)) => Moments::KeyPictures { apart },
            (None, None) => Moments::Spread(self.count),
        }
    }

    fn options(&self, control: Control, threads: &Threads) -> PictureOptions {
        PictureOptions {
            size: self.within.unwrap_or_default(),
            accuracy: if self.rough {
                Accuracy::KeyPicture
            } else {
                Accuracy::Exact
            },
            control,
            threads: threads.clone(),
            ..PictureOptions::default()
        }
    }

    fn write_sheet(&self, file: &Path, stem: &Path, grid: Grid, options: PictureOptions) -> Result<(), Box<dyn Error>> {
        let default = SheetOptions::default();
        let sheet = SheetOptions {
            columns: grid.0.get().into(),
            rows: grid.1.get().into(),
            size: self.within.unwrap_or(default.size),
            pictures: options,
        };
        let image = contact_sheet(&MappedFile::open(file)?, &sheet)?;
        let path = stem.with_added_extension(self.format.extension());
        write(&path, &image, self.quality.points(), self.replace.existing())
    }

    fn write_pictures(&self, file: &Path, stem: &Path, options: &PictureOptions) -> Result<(), Box<dyn Error>> {
        let failure = Mutex::new(None);
        pictures(&MappedFile::open(file)?, &self.moments(), options, |picture| {
            let result = picture.image.map_err(Into::into).and_then(|image| {
                let path = stem.with_added_extension(format!("{:04}.{}", picture.index + 1, self.format.extension()));
                write(&path, &image, self.quality.points(), self.replace.existing())
            });
            if let Err(error) = result {
                let text = format!(
                    "picture {} at {:.3} s: {error}",
                    picture.index + 1,
                    picture.wanted.as_secs_f64()
                );
                failure
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_or_insert(text);
            }
        })?;
        let failure = failure.into_inner().unwrap_or_else(PoisonError::into_inner);
        failure.map_or(Ok(()), |text| Err(text.into()))
    }
}

#[expect(
    clippy::print_stderr,
    reason = "the other videos go on after an error, which is reported here"
)]
pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let threads = args.threads.get();
    fs::create_dir_all(&args.output)?;
    let count = args.files.len();
    let meter = watch.control.stage(Stage::Files, Unit::Files, count as u64, 0.0);
    let failures = AtomicUsize::new(0);
    threads.run(&args.files, |file| {
        // the only video shows its own progress
        let control = if count == 1 {
            watch.control.clone()
        } else {
            watch.control.item(1.0 / count as f64)
        };
        if control.is_cancelled() {
            return;
        }
        let stem = args.output.join(file.file_name().unwrap_or_default());
        let options = args.options(control, &threads);
        let result = match args.sheet {
            Some(grid) => args.write_sheet(file, &stem, grid, options),
            None => args.write_pictures(file, &stem, &options),
        };
        meter.add(1);
        if let Err(error) = result
            && !watch.control.is_cancelled()
        {
            failures.fetch_add(1, Relaxed);
            let _quiet = watch.pause();
            eprintln!("{}: {}", file.display(), with_causes(&*error));
        }
    });
    watch.control.check()?;
    Ok(if failures.into_inner() == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
