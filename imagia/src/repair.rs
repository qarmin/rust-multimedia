use crate::{
    ColourSpace, Decode, Encode, Error, FillMode, Format, Image, Metadata, Result, Scale, Subsampling, TiffCompression,
    Verdict, prelude::*, report::Extent,
};

const REPAIR_JPEG_QUALITY: u8 = 95;

/// The frames of a damaged picture, of which a still one has a single one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameCounts {
    /// As they were stored, without being encoded again.
    pub whole: usize,
    /// With rows or colours missing.
    pub damaged: usize,
    /// Found, but nothing of them could be read; their time is added to the frame before them.
    pub lost: usize,
}

impl FrameCounts {
    /// Frames of the new file.
    pub const fn written(self) -> usize {
        self.whole + self.damaged
    }
}

/// What a codec makes of a damaged file frame by frame.
pub(crate) struct RewrittenFrames {
    pub bytes: Vec<u8>,
    pub frames: FrameCounts,
    /// Nothing between the frames was lost, nor the end of the file.
    pub is_gapless: bool,
    /// The file has or had more than one frame.
    pub is_animation: bool,
}

impl RewrittenFrames {
    fn is_complete(&self) -> bool {
        self.is_gapless && self.frames.damaged + self.frames.lost == 0
    }

    /// What the frames say about the file, whose first picture alone gave `first`.
    fn verdict(&self, first: Verdict) -> Verdict {
        let is_only_frame_whole = !self.is_animation && self.frames.damaged + self.frames.lost == 0;
        match first {
            Verdict::Intact | Verdict::Tolerated if self.is_complete() || is_only_frame_whole => first,
            _ => Verdict::Partial,
        }
    }
}

/// Where the size and the form of the picture in a repaired file come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Description {
    /// From the file itself.
    Stored,
    /// Worked out from the picture, as the file no longer says it: likely, but not certain.
    Guessed,
    /// From one of [`RepairOptions::references`], with its tables: right when that picture was taken with the same settings.
    Reference,
}

/// How [`Decode::repair_with`] repairs.
#[derive(Debug, Clone, Copy)]
pub struct RepairOptions<'a> {
    /// What replaces the rows that could not be read.
    pub fill: FillMode,
    /// Healthy files of the same source, as another picture of the same camera: a JPEG file that lost its size and its tables cannot be read without them.
    pub references: &'a [&'a [u8]],
}

impl Default for RepairOptions<'_> {
    fn default() -> Self {
        Self {
            fill: FillMode::Gray,
            references: &[],
        }
    }
}

/// A damaged file written back as a valid one by [`Decode::repair`].
#[derive(Debug)]
pub struct Repaired {
    /// The new file; the input bytes unchanged when the file was intact.
    pub bytes: Vec<u8>,
    pub verdict: Verdict,
    /// Rows read from the file when the codec reports them, see [`crate::DecodeReport::extent`].
    pub extent: Option<Extent>,
    /// What wrote the file, `None` when nothing was encoded: the input was intact and is returned as it was, or a JPEG was rewritten from its coefficients.
    pub encoder: Option<Encode>,
    /// Whether the new file has exactly the samples that were recovered (a damaged JPEG is rewritten from its coefficients with `FillMode::Gray`); false when the format has no lossless encoder here (JPEG is written at quality 95, formats without an encoder, and pictures the encoder of the format does not take, become PNG).
    pub lossless: bool,
    /// Of GIF, WebP and animated PNG files, when they were taken over one by one; `None` when only one picture was written.
    pub frames: Option<FrameCounts>,
    pub description: Description,
}

/// The encoder that writes the picture of a file of `format` back in the same format, and whether it keeps the samples.
fn same_format(format: Format, bits: u8) -> (Encode, bool) {
    match format {
        Format::Jpeg if bits > 8 => (
            Encode::Jpeg12 {
                quality: REPAIR_JPEG_QUALITY,
                subsampling: Subsampling::S444,
            },
            false,
        ),
        Format::Jpeg => (
            Encode::Jpeg {
                quality: REPAIR_JPEG_QUALITY,
                subsampling: Subsampling::S444,
            },
            false,
        ),
        Format::JpegLossless => (Encode::JPEG_LOSSLESS_SV1, true),
        Format::JpegLs => (Encode::JpegLs, true),
        Format::Png => (Encode::Png, true),
        Format::Tiff => (
            Encode::TiffWith {
                compression: TiffCompression::Deflate,
            },
            true,
        ),
        Format::Webp => (Encode::Webp, true),
        Format::Jpeg2000 => (Encode::JPEG2000_DEFAULT, true),
        Format::Htj2k => (Encode::HTJ2K_DEFAULT, true),
        Format::Jxl => (Encode::Jxl, true),
        Format::Qoi => (Encode::Qoi, true),
        Format::Pnm => (Encode::Pnm, true),
        Format::Bmp => (Encode::Bmp, true),
        Format::Tga => (Encode::Tga, true),
        Format::Psd => (Encode::Psd, true),
        Format::Dds => (Encode::Dds, true),
        Format::Exr => (Encode::Exr, true),
        Format::Hdr => (Encode::Hdr, true),
        Format::Dpx => (Encode::Dpx, true),
        Format::Heif => (Encode::HeifUncompressed, true),
        Format::Gif => (Encode::Gif, true),
        Format::Ico | Format::Icns | Format::Avif | Format::Svg | Format::Raw | Format::Rle | Format::Custom => {
            (Encode::Png, false)
        }
    }
}

/// The damaged JPEG rewritten from its coefficients, when that gives a file that decodes strictly.
#[cfg(feature = "jpeg")]
fn repaired_jpeg_coefficients(bytes: &[u8]) -> Option<Vec<u8>> {
    let fixed = crate::codecs::jpeg::transform::repair_jpeg(bytes).ok()?;
    Decode::new(&fixed).strict(true).run().ok()?;
    Some(fixed)
}

#[cfg(not(feature = "jpeg"))]
fn repaired_jpeg_coefficients(_: &[u8]) -> Option<Vec<u8>> {
    None
}

/// A PNG file with the wrong bits put right that its checksums tell.
#[cfg(feature = "png")]
fn corrected_png(decode: &Decode<'_>) -> Option<Vec<u8>> {
    let (bytes, forced) = decode.input();
    let format = forced.or_else(|| Format::detect(bytes))?;
    (format == Format::Png)
        .then(|| crate::codecs::png::raw::corrected::corrected(bytes, &decode.current_limits()))
        .flatten()
}

#[cfg(not(feature = "png"))]
fn corrected_png(_: &Decode<'_>) -> Option<Vec<u8>> {
    None
}

/// A WebP file with the wrong bits put right that make noise of a lossy picture, and whether these were certainly the wrong ones.
#[cfg(feature = "webp")]
fn corrected_webp(decode: &Decode<'_>) -> Option<(Vec<u8>, bool)> {
    let (bytes, forced) = decode.input();
    let format = forced.or_else(|| Format::detect(bytes))?;
    (format == Format::Webp)
        .then(|| crate::codecs::webp::rewrite::corrected(bytes, &decode.current_limits()))
        .flatten()
}

#[cfg(not(feature = "webp"))]
fn corrected_webp(_: &Decode<'_>) -> Option<(Vec<u8>, bool)> {
    None
}

/// The damaged PNG with the palette, the depth and the chunks that it had, when that gives a file that decodes strictly.
#[cfg(feature = "png")]
fn repaired_png_rows(bytes: &[u8], fill: FillMode, limits: &crate::Limits) -> Option<(Vec<u8>, Extent)> {
    use crate::codecs::png::raw::{RawOptions, corrected::is_within, decode_rows, resume::resumed};

    if !is_within(bytes, limits) {
        return None;
    }
    let options = RawOptions {
        ignore_checksums: true,
        max_bytes: limits.max_bytes,
    };
    let raw = decode_rows(bytes, &options).ok()?;
    let extent = Extent {
        valid_rows: raw.readable_rows() as usize,
        total_rows: raw.height as usize,
        bottom_up: false,
    };
    if extent.valid_rows == 0 {
        return None;
    }
    let completed = match resumed(bytes, &raw) {
        Some(behind) => behind.picture.completed_where(fill, |row| behind.is_there[row]),
        None => raw.completed(fill),
    };
    let fixed = completed.encode(raw.height).ok()?;
    Decode::new(&fixed).strict(true).run().ok()?;
    Some((fixed, extent))
}

#[cfg(not(feature = "png"))]
fn repaired_png_rows(_: &[u8], _: FillMode, _: &crate::Limits) -> Option<(Vec<u8>, Extent)> {
    None
}

/// The metadata that is still true for `image`, the decoded picture of a file of `format`.
fn metadata_of(bytes: &[u8], format: Format, image: &Image) -> Option<Metadata> {
    let mut metadata = crate::metadata(bytes).ok()?;
    metadata.icc = metadata.icc.filter(|icc| match ColourSpace::from_icc(icc) {
        Ok(ColourSpace::Cmyk) => false,
        Ok(ColourSpace::Gray) => image.color().is_gray(),
        Ok(_) => !image.color().is_gray(),
        Err(_) => true,
    });
    #[cfg(feature = "metadata")]
    if matches!(format, Format::Heif | Format::Avif | Format::Jxl) {
        // these decoders give upright pictures
        metadata = metadata.after_transform();
    }
    #[cfg(not(feature = "metadata"))]
    let _ = format;
    (metadata.exif.is_some() || metadata.xmp.is_some() || metadata.icc.is_some()).then_some(metadata)
}

/// The largest picture that `bytes` and the tables of a reference give.
#[cfg(feature = "jpeg")]
fn repaired_with_reference(decode: &Decode<'_>, references: &[&[u8]]) -> Option<(u64, Repaired)> {
    let (bytes, _) = decode.input();
    let limits = decode.current_limits();
    references
        .iter()
        .filter_map(|reference| {
            let file = crate::codecs::jpeg::transform::repair_with_reference(bytes, reference, &limits)?;
            let image = decode.with_input(&file).format(Format::Jpeg).strict(true).run().ok()?;
            let repaired = Repaired {
                bytes: file,
                verdict: Verdict::Partial,
                extent: None,
                encoder: None,
                lossless: true,
                frames: None,
                description: Description::Reference,
            };
            Some((u64::from(image.width()) * u64::from(image.height()), repaired))
        })
        .reduce(|best, next| if next.0 > best.0 { next } else { best })
}

#[cfg(not(feature = "jpeg"))]
fn repaired_with_reference(_: &Decode<'_>, _: &[&[u8]]) -> Option<(u64, Repaired)> {
    None
}

impl Decode<'_> {
    /// [`Decode::repair`] with [`RepairOptions::references`] for what a file no longer says about itself. A reference is only used when the file alone gives nothing or a much smaller picture (a lost JPEG often still has its preview); what is missing of it is gray, whatever [`RepairOptions::fill`] says.
    pub fn repair_with(self, options: &RepairOptions<'_>) -> Result<Repaired> {
        /// More than any preview has of its picture.
        const PREVIEW_SHARE: u64 = 4;
        let (bytes, forced) = self.input();
        let own = self.clone().repair(options.fill);
        let is_whole = own.as_ref().is_ok_and(|own| own.verdict != Verdict::Partial);
        let may_be_jpeg = matches!(forced.or_else(|| Format::detect(bytes)), None | Some(Format::Jpeg));
        if options.references.is_empty() || is_whole || !may_be_jpeg {
            return own;
        }
        let own_area = own
            .as_ref()
            .ok()
            .and_then(|own| crate::info(&own.bytes).ok())
            .map_or(0, |info| u64::from(info.width) * u64::from(info.height));
        match repaired_with_reference(&self, options.references) {
            Some((area, repaired)) if area > own_area.saturating_mul(PREVIEW_SHARE) => Ok(repaired),
            _ => own,
        }
    }

    /// Reads as much of a damaged file as [`Decode::partial`] gets and writes the picture back as a valid file of the same format (a JPEG from its coefficients with `FillMode::Gray`, at quality 95 otherwise; a PNG with its own palette, depth and chunks, after wrong bits that its checksums tell were put right, and with the rows behind damage, whose brightness can be a guess; a lossy WebP after single wrong bits were put right that make noise of everything behind them; the frames of GIF, animated PNG and WebP files one by one, whole ones as they are stored; ICO, ICNS, AVIF, SVG, camera raw and DICOM RLE as PNG; see [`Repaired::lossless`]), with the rows after the recovered extent filled by `fill` and the EXIF, XMP and ICC of the file kept where the new format can hold them and they describe the new picture (not the CMYK profile of a picture written as RGB). [`Decode::orient`], [`Decode::to_srgb`], [`Decode::keep_cmyk`] and [`Decode::scale`] are ignored. An intact file comes back unchanged, a tolerated one (bad checksums, trailing data) is rewritten. Parts of a baseline JPEG or a TIFF that are at the wrong place because bytes in front of them are lost, added or changed are put back where they fit; a file of an unknown format is searched for a picture. The strips of a TIFF file whose directory is lost, as it mostly is when the end of the file is cut off, are read with a size and a form that the samples lead to, see [`Repaired::description`]. Bytes without any header are taken for the rows of an uncompressed bitmap only when [`Decode::format`] says [`Format::Bmp`], see [`Repaired::description`]. A file with no recoverable picture gives the error of the partial decode.
    pub fn repair(self, fill: FillMode) -> Result<Repaired> {
        let corrected = corrected_png(&self).map(|file| (file, true));
        if let Some((file, is_certain)) = corrected.or_else(|| corrected_webp(&self))
            && let Ok(mut repaired) = self.with_input(&file).repair_as_it_is(fill)
        {
            repaired.verdict = match repaired.verdict {
                Verdict::Intact | Verdict::Tolerated if !is_certain => Verdict::Partial,
                Verdict::Intact => Verdict::Tolerated,
                other => other,
            };
            return Ok(repaired);
        }
        self.repair_as_it_is(fill)
    }

    fn repair_as_it_is(self, fill: FillMode) -> Result<Repaired> {
        let (bytes, forced) = self.input();
        let Some(format) = forced.or_else(|| Format::detect(bytes)) else {
            let file = crate::decode::from_picture(&self, bytes).ok_or(Error::UnknownFormat)?;
            let format = Format::detect(&file).ok_or(Error::UnknownFormat)?;
            let mut repaired = self.with_input(&file).format(format).repair(fill)?;
            // samples of a TIFF have no checksum that would tell whether some are lost
            let has_new_header = matches!(file, alloc::borrow::Cow::Owned(_));
            repaired.verdict = match repaired.verdict {
                _ if format == Format::Tiff || has_new_header => Verdict::Partial,
                Verdict::Intact => Verdict::Tolerated,
                other => other,
            };
            if format == Format::Gif && has_new_header {
                repaired.description = Description::Guessed;
            }
            return Ok(repaired);
        };
        let whole = self
            .format(format)
            .orient(false)
            .to_srgb(false)
            .keep_cmyk(false)
            .scale(Scale::Full);
        let report = whole.clone().run_report();
        let (verdict, extent) = (report.verdict, report.extent);
        let limits = whole.current_limits();
        let rewritten = crate::codecs::rewrite_frames(format, bytes, fill, &limits);
        let is_whole = |file: &RewrittenFrames| file.verdict(verdict) == Verdict::Intact;
        if verdict == Verdict::Intact && rewritten.as_ref().is_none_or(is_whole) {
            return Ok(Repaired {
                bytes: bytes.to_vec(),
                verdict,
                extent,
                encoder: None,
                lossless: true,
                frames: rewritten.map(|file| file.frames),
                description: Description::Stored,
            });
        }
        if let Some(file) = rewritten
            && whole.with_input(&file.bytes).strict(true).run().is_ok()
        {
            return Ok(Repaired {
                verdict: file.verdict(verdict),
                extent,
                encoder: Some(same_format(format, 8).0),
                lossless: true,
                frames: Some(file.frames),
                description: Description::Stored,
                bytes: file.bytes,
            });
        }
        if format == Format::Jpeg
            && fill == FillMode::Gray
            && let Some(bytes) = repaired_jpeg_coefficients(bytes)
        {
            return Ok(Repaired {
                bytes,
                verdict,
                extent,
                encoder: None,
                lossless: true,
                frames: None,
                description: Description::Stored,
            });
        }
        if format == Format::Png
            && let Some((bytes, own_extent)) = repaired_png_rows(bytes, fill, &limits)
        {
            // the rows as they are stored end later than the picture of the decoder
            let is_lost = report.image.is_none();
            return Ok(Repaired {
                bytes,
                verdict: if is_lost { Verdict::Partial } else { verdict },
                extent: if is_lost { Some(own_extent) } else { extent },
                encoder: Some(Encode::Png),
                lossless: true,
                frames: None,
                description: Description::Stored,
            });
        }
        #[cfg(feature = "bmp")]
        if format == Format::Bmp
            && report.image.is_none()
            && let Some((file, description)) = crate::codecs::bmp::headless::headless(bytes)
        {
            let found = whole.with_input(&file).run_report();
            if found.image.is_some() {
                let mut repaired = written_back(&file, format, found, fill, Verdict::Partial)?;
                repaired.description = description;
                return Ok(repaired);
            }
        }
        #[cfg(feature = "tiff")]
        if (format == Format::Tiff || format == Format::Raw && report.image.is_none())
            && let Some(file) = crate::codecs::tiff::rebase::rebased(bytes)
        {
            // a header that leads to the wrong place can look like that of a camera
            let format = Format::detect(&file).unwrap_or(format);
            let moved = whole.with_input(&file).format(format).run_report();
            if moved.image.is_some() {
                return written_back(&file, format, moved, fill, Verdict::Partial);
            }
        }
        #[cfg(feature = "tiff")]
        if format == Format::Tiff
            && report.image.is_none()
            && let Some(file) = crate::codecs::tiff::headless::headless(bytes, &limits)
        {
            let found = whole.with_input(&file).run_report();
            if found.image.is_some() {
                let mut repaired = written_back(&file, format, found, fill, Verdict::Partial)?;
                repaired.description = Description::Guessed;
                return Ok(repaired);
            }
        }
        written_back(bytes, format, report, fill, verdict)
    }
}

/// Strips and tiles are read on their own, so there can be good ones behind the first damaged one: the rows in front of those that have only one colour at the end.
fn rows_before_empty_end(image: &Image) -> usize {
    fn count<T: PartialEq>(samples: &[T], row_len: usize, channels: usize) -> usize {
        let last = &samples[samples.len() - row_len..];
        if last.chunks_exact(channels).any(|pixel| pixel != &last[..channels]) {
            return samples.len() / row_len;
        }
        let empty = samples.rchunks_exact(row_len).take_while(|&row| row == last).count();
        samples.len() / row_len - empty
    }
    let channels = image.channels();
    let row_len = image.width() as usize * channels;
    match image.pixels() {
        crate::Pixels::U8(samples) => count(samples, row_len, channels),
        crate::Pixels::U16(samples) => count(samples, row_len, channels),
    }
}

#[cfg(feature = "webp")]
fn is_lossy_webp(bytes: &[u8], format: Format) -> bool {
    format == Format::Webp && crate::codecs::webp::is_lossy_still(bytes)
}

#[cfg(not(feature = "webp"))]
fn is_lossy_webp(_: &[u8], _: Format) -> bool {
    false
}

/// The picture of `report` as a new file of `format`, with the metadata of `bytes`.
fn written_back(
    bytes: &[u8],
    format: Format,
    mut report: crate::DecodeReport,
    fill: FillMode,
    verdict: Verdict,
) -> Result<Repaired> {
    let extent = report.extent;
    if format == Format::Tiff
        && let (Some(image), Some(extent)) = (&report.image, &mut report.extent)
    {
        extent.valid_rows = extent.valid_rows.max(rows_before_empty_end(image));
    }
    // the row of blocks in which damage begins is right up to there, and the decoder leaves the rest gray
    if fill != FillMode::Gray || !is_lossy_webp(bytes, format) {
        report.fill_unrecovered(fill);
    }
    let image = report
        .image
        .ok_or_else(|| report.partial_error.unwrap_or(Error::UnknownFormat))?;
    let (mut encoder, mut lossless) = same_format(format, image.bits());
    let mut out = match image.encode(encoder) {
        Err(Error::Unsupported { .. }) if encoder != Encode::Png => {
            (encoder, lossless) = (Encode::Png, false);
            image.encode(encoder)?
        }
        other => other?,
    };
    if let Some(metadata) = metadata_of(bytes, format, &image)
        && let Ok(with_metadata) = crate::embed_metadata(&out, &metadata)
    {
        out = with_metadata;
    }
    Ok(Repaired {
        bytes: out,
        verdict,
        extent,
        encoder: Some(encoder),
        lossless,
        frames: None,
        description: Description::Stored,
    })
}
