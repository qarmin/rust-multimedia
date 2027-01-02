//! What is measured: every case is one piece of work that all libraries do from the same input.

use imagia::{ColorType, Encode, Image, Subsampling};
use zune_core::colorspace::ColorSpace;

use crate::{
    Result,
    pictures::{self, Picture},
    rivals::{self, TurboSettings},
    webp_c,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Chroma {
    Gray,
    S444,
    S422,
    S420,
}

pub enum Work {
    Decode { bytes: Vec<u8>, rgba: bool },
    Encode { image: Image, how: Encode },
}

/// The time of a run counts, and the length of what it returns: for an encoder the size of the file.
pub type Run = Box<dyn Fn() -> Result<Vec<u8>>>;

pub struct Case {
    pub name: String,
    pub work: Work,
    pub runs: Vec<(&'static str, Run)>,
}

pub const OURS: &str = "imagia";

/// One thread, a new buffer for every picture, the way an application would call it.
pub fn imagia_run(work: &Work) -> Run {
    match work {
        Work::Decode { bytes, rgba } => {
            let (bytes, rgba) = (bytes.clone(), *rgba);
            Box::new(move || {
                let decode = imagia::Decode::new(&bytes).threads(1);
                if rgba {
                    let mut out = Vec::new();
                    decode.run_rgba_into(&mut out)?;
                    return Ok(out);
                }
                match decode.run()?.into_pixels() {
                    imagia::Pixels::U8(samples) => Ok(samples),
                    imagia::Pixels::U16(_) => Err("an 8-bit picture was expected".into()),
                }
            })
        }
        Work::Encode { image, how } => {
            let (image, how) = (image.clone(), *how);
            Box::new(move || Ok(image.encode_threaded(how, 1)?))
        }
    }
}

fn run(f: impl Fn() -> Result<Vec<u8>> + 'static) -> Run {
    Box::new(f)
}

/// One source picture and the cases made of it so far.
struct Builder<'a> {
    content: &'a str,
    picture: &'a Picture,
    /// A case is only prepared when its name holds all of these.
    words: &'a [String],
    cases: &'a mut Vec<Case>,
}

impl Builder<'_> {
    fn name(&self, kind: &str, variant: &str) -> Option<String> {
        let Picture { width, height, .. } = self.picture;
        let name = format!("{kind} | {} {variant} | {width}x{height}", self.content);
        self.words.iter().all(|word| name.contains(word)).then_some(name)
    }

    fn add(&mut self, name: String, work: Work, rivals: Vec<(&'static str, Run)>) {
        let mut runs = vec![(OURS, imagia_run(&work))];
        runs.extend(rivals);
        self.cases.push(Case { name, work, runs });
    }
}

struct JpegFile {
    variant: &'static str,
    chroma: Chroma,
    quality: u8,
    rgba: bool,
    progressive: bool,
    restart: bool,
}

const JPEG_FILE: JpegFile = JpegFile {
    variant: "4:2:0 q80 RGB",
    chroma: Chroma::S420,
    quality: 80,
    rgba: false,
    progressive: false,
    restart: false,
};

const JPEG_FILES: [JpegFile; 9] = [
    JPEG_FILE,
    JpegFile {
        variant: "4:2:0 q80 RGBA",
        rgba: true,
        ..JPEG_FILE
    },
    JpegFile {
        variant: "4:2:0 q95 RGB",
        quality: 95,
        ..JPEG_FILE
    },
    JpegFile {
        variant: "4:2:0 q80 restart RGB",
        restart: true,
        ..JPEG_FILE
    },
    JpegFile {
        variant: "4:2:2 q85 RGB",
        chroma: Chroma::S422,
        quality: 85,
        ..JPEG_FILE
    },
    JpegFile {
        variant: "4:4:4 q90 RGB",
        chroma: Chroma::S444,
        quality: 90,
        ..JPEG_FILE
    },
    JpegFile {
        variant: "4:4:4 q90 RGBA",
        chroma: Chroma::S444,
        quality: 90,
        rgba: true,
        ..JPEG_FILE
    },
    JpegFile {
        variant: "gray q80",
        chroma: Chroma::Gray,
        ..JPEG_FILE
    },
    JpegFile {
        variant: "progressive 4:2:0 q80 RGB",
        progressive: true,
        ..JPEG_FILE
    },
];

fn jpeg_file(picture: &Picture, file: &JpegFile) -> Result<Vec<u8>> {
    if file.restart {
        let image = Image::from_u8(picture.width, picture.height, ColorType::Rgb, picture.rgb.clone())?;
        return Ok(image.encode(Encode::JpegRestart {
            quality: file.quality,
            subsampling: Subsampling::S420,
            interval: picture.width.div_ceil(16) as u16,
            optimize: false,
        })?);
    }
    let settings = TurboSettings {
        quality: file.quality,
        chroma: file.chroma,
        progressive: file.progressive,
    };
    let gray = (file.chroma == Chroma::Gray).then(|| picture.gray());
    rivals::turbo_encode(
        gray.as_ref().unwrap_or(&picture.rgb),
        picture.width,
        picture.height,
        &settings,
    )
}

fn jpeg_decoding(build: &mut Builder<'_>) -> Result<()> {
    for file in &JPEG_FILES {
        let Some(name) = build.name("JPEG decode", file.variant) else {
            continue;
        };
        let bytes = jpeg_file(build.picture, file)?;
        let (space, format) = match (file.chroma, file.rgba) {
            (Chroma::Gray, _) => (ColorSpace::Luma, turbojpeg::PixelFormat::GRAY),
            (_, true) => (ColorSpace::RGBA, turbojpeg::PixelFormat::RGBA),
            _ => (ColorSpace::RGB, turbojpeg::PixelFormat::RGB),
        };
        let (b1, b2, b3) = (bytes.clone(), bytes.clone(), bytes.clone());
        let mut runs = vec![
            ("zune-jpeg", run(move || rivals::zune_jpeg(&b1, space))),
            ("libjpeg-turbo", run(move || rivals::turbo_decode(&b2, format))),
        ];
        if !file.rgba {
            runs.push(("jpeg-decoder", run(move || rivals::jpeg_decoder(&b3))));
        }
        let work = Work::Decode { bytes, rgba: file.rgba };
        build.add(name, work, runs);
    }
    Ok(())
}

fn shared(samples: &[u8]) -> std::rc::Rc<[u8]> {
    samples.into()
}

fn jpeg_encoding(build: &mut Builder<'_>) -> Result<()> {
    let picture = build.picture;
    let (w, h) = (picture.width, picture.height);
    let rgb = shared(&picture.rgb);
    for (variant, quality, chroma, subsampling) in [
        ("4:2:0 q75", 75, Chroma::S420, Subsampling::S420),
        ("4:2:0 q90", 90, Chroma::S420, Subsampling::S420),
        ("4:4:4 q90", 90, Chroma::S444, Subsampling::S444),
    ] {
        let Some(name) = build.name("JPEG encode", variant) else {
            continue;
        };
        let (r1, r2) = (rgb.clone(), rgb.clone());
        let settings = TurboSettings {
            quality,
            chroma,
            progressive: false,
        };
        let work = Work::Encode {
            image: Image::from_u8(w, h, ColorType::Rgb, rgb.to_vec())?,
            how: Encode::Jpeg { quality, subsampling },
        };
        let runs = vec![
            (
                "jpeg-encoder",
                run(move || rivals::jpeg_encoder(&r1, w, h, quality, chroma)),
            ),
            ("libjpeg-turbo", run(move || rivals::turbo_encode(&r2, w, h, &settings))),
        ];
        build.add(name, work, runs);
    }
    Ok(())
}

fn png_cases(build: &mut Builder<'_>) -> Result<()> {
    let picture = build.picture;
    let size = (picture.width, picture.height);
    for (variant, color, png_color, samples) in [
        ("RGB", ColorType::Rgb, png::ColorType::Rgb, picture.rgb.clone()),
        ("RGBA", ColorType::Rgba, png::ColorType::Rgba, picture.rgba()),
        ("gray", ColorType::Gray, png::ColorType::Grayscale, picture.gray()),
    ] {
        if let Some(name) = build.name("PNG decode", variant) {
            let bytes = rivals::png_encode(&samples, size, png_color, png::Compression::Balanced)?;
            let (b1, b2) = (bytes.clone(), bytes.clone());
            build.add(
                name,
                Work::Decode { bytes, rgba: false },
                vec![
                    ("png", run(move || rivals::png_decode(&b1))),
                    ("zune-png", run(move || rivals::zune_png(&b2))),
                ],
            );
        }
        if let Some(name) = build.name("PNG encode", variant) {
            let (s1, s2) = (shared(&samples), shared(&samples));
            let image = Image::from_u8(size.0, size.1, color, samples)?;
            let encode = move |samples: std::rc::Rc<[u8]>, compression| {
                run(move || rivals::png_encode(&samples, size, png_color, compression))
            };
            build.add(
                name,
                Work::Encode {
                    image,
                    how: Encode::Png,
                },
                vec![
                    ("png balanced", encode(s1, png::Compression::Balanced)),
                    ("png fast", encode(s2, png::Compression::Fast)),
                ],
            );
        }
    }
    Ok(())
}

fn webp_cases(build: &mut Builder<'_>) -> Result<()> {
    let size @ (w, h) = (build.picture.width, build.picture.height);
    let rgb = shared(&build.picture.rgb);
    for (variant, quality) in [("lossy q75", Some(75)), ("lossy q90", Some(90)), ("lossless", None)] {
        if let Some(name) = build.name("WebP decode", variant) {
            let bytes = webp_c::encode(&rgb, w, h, quality)?;
            let (b1, b2) = (bytes.clone(), bytes.clone());
            build.add(
                name,
                Work::Decode { bytes, rgba: false },
                vec![
                    ("image-webp", run(move || rivals::image_webp_decode(&b1))),
                    ("libwebp", run(move || Ok(webp_c::decode(&b2, size, false)))),
                ],
            );
        }
        if let Some(name) = build.name("WebP encode", variant) {
            let (r1, r2) = (rgb.clone(), rgb.clone());
            build.add(
                name,
                Work::Encode {
                    image: Image::from_u8(w, h, ColorType::Rgb, rgb.to_vec())?,
                    how: quality.map_or(Encode::Webp, |quality| Encode::WebpLossy { quality }),
                },
                vec![
                    ("image-webp", run(move || rivals::image_webp_encode(&r1, w, h, quality))),
                    ("libwebp", run(move || webp_c::encode(&r2, w, h, quality))),
                ],
            );
        }
    }
    if let Some(name) = build.name("WebP encode", "lossless fast") {
        let image = Image::from_u8(w, h, ColorType::Rgb, rgb.to_vec())?;
        let how = Encode::WebpFast;
        build.add(
            name,
            Work::Encode { image, how },
            vec![("image-webp", run(move || rivals::image_webp_encode(&rgb, w, h, None)))],
        );
    }
    Ok(())
}

fn gif_cases(build: &mut Builder<'_>) -> Result<()> {
    let picture = build.picture;
    if let Some(name) = build.name("GIF decode", "RGBA") {
        let image = Image::from_u8(picture.width, picture.height, ColorType::Rgb, picture.rgb.clone())?;
        let bytes = image.encode(Encode::GifQuantized { dither: false })?;
        let b1 = bytes.clone();
        build.add(
            name,
            Work::Decode { bytes, rgba: true },
            vec![("gif", run(move || rivals::gif_decode(&b1)))],
        );
    }
    Ok(())
}

/// The cases whose names hold all of `words`.
pub fn matching(words: &[String]) -> Result<Vec<Case>> {
    let mut cases = Vec::new();
    let pictures = [("photo", pictures::photos()?), ("screen", pictures::screens())];
    for part in [jpeg_decoding, jpeg_encoding, png_cases, webp_cases, gif_cases] {
        for (content, sizes) in &pictures {
            for picture in sizes {
                part(&mut Builder {
                    content,
                    picture,
                    words,
                    cases: &mut cases,
                })?;
            }
        }
    }
    Ok(cases)
}
