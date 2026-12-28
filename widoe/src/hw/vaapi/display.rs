//! A device with everything that is made on it, each destroyed when it is dropped.

mod encoding;

use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    fs::{File, OpenOptions},
    os::fd::AsRawFd,
    ptr,
};

use super::{
    ffi::{
        VA_ATTRIB_NOT_SUPPORTED, VA_FOURCC_NV12, VA_FOURCC_P010, VA_INVALID_ID, VA_INVALID_SURFACE, VA_LSB_FIRST,
        VA_PROGRESSIVE, VA_STATUS_ERROR_DECODING_ERROR, VA_STATUS_SUCCESS, VABufferID, VABufferType, VAConfigAttrib,
        VAConfigAttribMaxPictureHeight, VAConfigAttribMaxPictureWidth, VAConfigAttribRTFormat, VAEntrypoint, VAImage,
        VAImageFormat, VAProfile, VASurfaceID,
    },
    library::{Functions, VAConfigID, VAContextID, VADisplay, VAStatus, functions},
};
use crate::{
    decoders::common::error::Result,
    hw::{
        decoder::refused,
        frames::{Format, MappedPicture, PlanePlace},
        plain::Plain,
    },
};

/// A `VADisplay` on a render node.
pub(super) struct Display {
    functions: &'static Functions,
    raw: VADisplay,
    /// The display uses it as long as it exists.
    _node: File,
}

// SAFETY: the pointer is only a handle, and libva may be called from any thread.
unsafe impl Send for Display {}
// SAFETY: as above; the drivers lock what calls for the same display share.
unsafe impl Sync for Display {}

/// The largest pictures and the formats of surfaces of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ProfileLimits {
    pub(super) surface_formats: u32,
    pub(super) largest: Option<(u32, u32)>,
}

unsafe extern "C" fn ignore_message(_context: *mut c_void, _message: *const c_char) {}

/// Sizes and counts are far below, as they were checked against the limits before.
fn signed(value: usize) -> c_int {
    c_int::try_from(value).unwrap_or(c_int::MAX)
}

fn check(functions: &Functions, status: VAStatus, what: &str) -> Result<()> {
    if status == VA_STATUS_SUCCESS as VAStatus {
        return Ok(());
    }
    // SAFETY: the text for any status is constant and ends with a zero.
    let text = unsafe { CStr::from_ptr((functions.error_text)(status)) };
    Err(refused(format_args!("{what}: {} ({status})", text.to_string_lossy())))
}

impl Display {
    pub(super) fn open(node: &str) -> Result<Self> {
        let functions = functions()?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(node)
            .map_err(|error| refused(format_args!("cannot open {node}: {error}")))?;
        // SAFETY: the file stays open as long as the display exists.
        let raw = unsafe { (functions.get_display)(file.as_raw_fd()) };
        if raw.is_null() {
            return Err(refused(format_args!("libva has no display for {node}")));
        }
        // SAFETY: the display is valid and the callback uses nothing. Without it libva writes to the standard error.
        unsafe { (functions.set_info_callback)(raw, Some(ignore_message), ptr::null_mut()) };
        let (mut major, mut minor) = (0, 0);
        // SAFETY: the display is valid, as are the places for the version.
        let status = unsafe { (functions.initialize)(raw, &raw mut major, &raw mut minor) };
        check(functions, status, "vaInitialize")?;
        Ok(Self {
            functions,
            raw,
            _node: file,
        })
    }

    fn check(&self, status: VAStatus, what: &str) -> Result<()> {
        check(self.functions, status, what)
    }

    pub(super) fn driver(&self) -> String {
        // SAFETY: the display is initialized.
        let text = unsafe { (self.functions.vendor)(self.raw) };
        if text.is_null() {
            return String::new();
        }
        // SAFETY: the driver keeps the text, which ends with a zero.
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        without_empty_build(&text).to_owned()
    }

    /// Whether the driver has this way to use the profile.
    pub(super) fn has(&self, profile: VAProfile, entrypoint: VAEntrypoint) -> bool {
        // SAFETY: the display is initialized.
        let most = unsafe { (self.functions.max_entrypoints)(self.raw) }.max(1);
        let mut entrypoints: Vec<VAEntrypoint> = vec![0; most as usize];
        let mut count = 0;
        // SAFETY: the list has room for as many as the driver knows.
        let status =
            unsafe { (self.functions.entrypoints)(self.raw, profile, entrypoints.as_mut_ptr(), &raw mut count) };
        let known = entrypoints.iter().take(count.max(0) as usize);
        status == VA_STATUS_SUCCESS as VAStatus && known.copied().any(|known| known == entrypoint)
    }

    pub(super) fn limits(&self, profile: VAProfile, entrypoint: VAEntrypoint) -> ProfileLimits {
        let mut attributes = [
            VAConfigAttribRTFormat,
            VAConfigAttribMaxPictureWidth,
            VAConfigAttribMaxPictureHeight,
        ]
        .map(|kind| VAConfigAttrib {
            type_: kind,
            value: VA_ATTRIB_NOT_SUPPORTED,
        });
        // SAFETY: the driver writes the values of as many attributes as the list has.
        let status = unsafe {
            (self.functions.attributes)(
                self.raw,
                profile,
                entrypoint,
                attributes.as_mut_ptr(),
                signed(attributes.len()),
            )
        };
        let [formats, width, height] = attributes.map(|attribute| {
            let is_known = status == VA_STATUS_SUCCESS as VAStatus && attribute.value != VA_ATTRIB_NOT_SUPPORTED;
            is_known.then_some(attribute.value)
        });
        ProfileLimits {
            surface_formats: formats.unwrap_or(0),
            largest: width.zip(height).filter(|&(width, height)| width > 0 && height > 0),
        }
    }

    /// Surfaces of `format`, one of `VA_RT_FORMAT_...`.
    pub(super) fn create_surfaces(
        &self,
        format: u32,
        (width, height): (u32, u32),
        count: usize,
    ) -> Result<Vec<VASurfaceID>> {
        let mut surfaces = vec![VA_INVALID_SURFACE; count];
        // SAFETY: the list has room for `count` surfaces, and there are no attributes.
        let status = unsafe {
            (self.functions.create_surfaces)(
                self.raw,
                format,
                width,
                height,
                surfaces.as_mut_ptr(),
                count as c_uint,
                ptr::null_mut(),
                0,
            )
        };
        self.check(status, "vaCreateSurfaces")?;
        Ok(surfaces)
    }

    /// The driver has to be done with them.
    pub(super) fn destroy_surfaces(&self, surfaces: &mut [VASurfaceID]) {
        if !surfaces.is_empty() {
            // SAFETY: they were made on this display, and nobody uses them any more.
            unsafe { (self.functions.destroy_surfaces)(self.raw, surfaces.as_mut_ptr(), signed(surfaces.len())) };
        }
    }

    /// Waits until everything is done that was sent for the surface. Returns whether all of it could be decoded.
    pub(super) fn wait(&self, surface: VASurfaceID) -> Result<bool> {
        // SAFETY: the surface belongs to this display.
        let status = unsafe { (self.functions.sync_surface)(self.raw, surface) };
        if status == VA_STATUS_ERROR_DECODING_ERROR as VAStatus {
            return Ok(false);
        }
        self.check(status, "vaSyncSurface").map(|()| true)
    }

    /// Lets `read` look at the samples of a surface that is decoded.
    pub(super) fn look<T>(
        &self,
        surface: VASurfaceID,
        size: (u32, u32),
        format: Format,
        read: impl FnOnce(&MappedPicture<'_>) -> Result<T>,
    ) -> Result<T> {
        let image = match self.image_of(surface) {
            Ok(image) if format_of(&image.raw) == Some(format) => image,
            // the surface cannot be seen as it lies in memory, only a copy of it
            _ => self.copied_image(surface, size, format)?,
        };
        let mut memory = ptr::null_mut();
        // SAFETY: the buffer belongs to the image, which is unmapped before it is destroyed.
        let status = unsafe { (self.functions.map_buffer)(self.raw, image.raw.buf, &raw mut memory) };
        self.check(status, "vaMapBuffer")?;
        let result = if memory.is_null() {
            Err(refused("vaMapBuffer gave no memory"))
        } else {
            // SAFETY: the driver mapped `data_size` bytes, which stay until the buffer is unmapped below.
            let bytes = unsafe { std::slice::from_raw_parts(memory.cast::<u8>(), image.raw.data_size as usize) };
            read(&mapped(&image.raw, bytes, format))
        };
        // SAFETY: it was mapped above, and `bytes` is not used any more.
        unsafe { (self.functions.unmap_buffer)(self.raw, image.raw.buf) };
        result
    }

    fn image_of(&self, surface: VASurfaceID) -> Result<Image<'_>> {
        let mut raw = VAImage::zeroed();
        // SAFETY: the surface belongs to this display, and `raw` is a place for the image.
        let status = unsafe { (self.functions.derive_image)(self.raw, surface, &raw mut raw) };
        self.check(status, "vaDeriveImage")?;
        Ok(Image { display: self, raw })
    }

    fn new_image(&self, (width, height): (u32, u32), format: Format) -> Result<Image<'_>> {
        let mut description = VAImageFormat::zeroed();
        (description.fourcc, description.bits_per_pixel) = match format {
            Format::Nv12 => (VA_FOURCC_NV12, 12),
            Format::P010 => (VA_FOURCC_P010, 24),
        };
        description.byte_order = VA_LSB_FIRST;
        let mut raw = VAImage::zeroed();
        // SAFETY: both structures live until the call is over.
        let status = unsafe {
            (self.functions.create_image)(
                self.raw,
                &raw mut description,
                signed(width as usize),
                signed(height as usize),
                &raw mut raw,
            )
        };
        self.check(status, "vaCreateImage")?;
        Ok(Image { display: self, raw })
    }

    fn copied_image(&self, surface: VASurfaceID, size: (u32, u32), format: Format) -> Result<Image<'_>> {
        let image = self.new_image(size, format)?;
        let (width, height) = size;
        // SAFETY: surface and image belong to this display and have the same size.
        let status = unsafe { (self.functions.get_image)(self.raw, surface, 0, 0, width, height, image.raw.image_id) };
        self.check(status, "vaGetImage")?;
        Ok(image)
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        // SAFETY: everything that was made on the display holds a reference to it, so nothing of that is left.
        unsafe { (self.functions.terminate)(self.raw) };
    }
}

struct Image<'a> {
    display: &'a Display,
    raw: VAImage,
}

impl Drop for Image<'_> {
    fn drop(&mut self) {
        // SAFETY: the image was made on this display and is destroyed once.
        unsafe { (self.display.functions.destroy_image)(self.display.raw, self.raw.image_id) };
    }
}

const fn format_of(image: &VAImage) -> Option<Format> {
    match image.format.fourcc {
        VA_FOURCC_NV12 => Some(Format::Nv12),
        VA_FOURCC_P010 => Some(Format::P010),
        _ => None,
    }
}

fn mapped<'a>(image: &VAImage, bytes: &'a [u8], format: Format) -> MappedPicture<'a> {
    let [luma, chroma, _] = image.offsets.map(|offset| offset as usize);
    let [luma_pitch, chroma_pitch, _] = image.pitches.map(|pitch| pitch as usize);
    MappedPicture {
        bytes,
        format,
        luma: PlanePlace {
            offset: luma,
            pitch: luma_pitch,
        },
        chroma: PlanePlace {
            offset: chroma,
            pitch: chroma_pitch,
        },
    }
}

/// What the driver needs for pictures of one size and profile. Whoever keeps it has to keep the display too.
#[derive(Debug, Clone, Copy)]
pub(super) struct Context {
    config: VAConfigID,
    context: VAContextID,
}

impl Display {
    /// `settings` are the attributes besides the format.
    pub(super) fn create_context(
        &self,
        profile: VAProfile,
        entrypoint: VAEntrypoint,
        surface_format: u32,
        (width, height): (u32, u32),
        is_progressive: bool,
        settings: &[VAConfigAttrib],
        surfaces: &mut [VASurfaceID],
    ) -> Result<Context> {
        let mut attributes = vec![VAConfigAttrib {
            type_: VAConfigAttribRTFormat,
            value: surface_format,
        }];
        attributes.extend_from_slice(settings);
        let mut config = VA_INVALID_ID;
        // SAFETY: the list has as many attributes as it says, and `config` is a place for the result.
        let status = unsafe {
            (self.functions.create_config)(
                self.raw,
                profile,
                entrypoint,
                attributes.as_mut_ptr(),
                signed(attributes.len()),
                &raw mut config,
            )
        };
        self.check(status, "vaCreateConfig")?;
        let mut context = VA_INVALID_ID;
        let flags = if is_progressive { VA_PROGRESSIVE } else { 0 };
        // SAFETY: configuration and surfaces belong to this display.
        let status = unsafe {
            (self.functions.create_context)(
                self.raw,
                config,
                signed(width as usize),
                signed(height as usize),
                flags as c_int,
                surfaces.as_mut_ptr(),
                signed(surfaces.len()),
                &raw mut context,
            )
        };
        let result = self.check(status, "vaCreateContext");
        if result.is_err() {
            // SAFETY: it was made above, and nothing uses it.
            unsafe { (self.functions.destroy_config)(self.raw, config) };
        }
        result.map(|()| Context { config, context })
    }

    /// Everything that was sent to the context has to be decoded.
    pub(super) fn destroy_context(&self, context: Context) {
        // SAFETY: both were made by `create_context`, whose result is given back once.
        unsafe {
            (self.functions.destroy_context)(self.raw, context.context);
            (self.functions.destroy_config)(self.raw, context.config);
        }
    }

    pub(super) const fn picture(&self, context: Context) -> Commands<'_> {
        Commands {
            display: self,
            context: context.context,
            buffers: Vec::new(),
        }
    }
}

/// The buffers that tell the driver what to do with one picture.
pub(super) struct Commands<'a> {
    display: &'a Display,
    context: VAContextID,
    buffers: Vec<VABufferID>,
}

impl Commands<'_> {
    pub(super) fn add<T: Plain>(&mut self, kind: VABufferType, value: &T) -> Result<()> {
        // SAFETY: the value is as large as it says.
        unsafe { self.add_memory(kind, size_of::<T>(), ptr::from_ref(value).cast()) }
    }

    pub(super) fn add_bytes(&mut self, kind: VABufferType, bytes: &[u8]) -> Result<()> {
        // SAFETY: the slice is as long as it says.
        unsafe { self.add_memory(kind, bytes.len(), bytes.as_ptr().cast()) }
    }

    /// # Safety
    ///
    /// `size` bytes have to be readable at `data`.
    unsafe fn add_memory(&mut self, kind: VABufferType, size: usize, data: *const c_void) -> Result<()> {
        let (display, context) = (self.display, self.context);
        let size = c_uint::try_from(size).map_err(|_| refused("a slice is too large"))?;
        let mut buffer = VA_INVALID_ID;
        // SAFETY: the caller promises that the data is readable; libva copies it and never writes to it.
        let status = unsafe {
            (display.functions.create_buffer)(display.raw, context, kind, size, 1, data.cast_mut(), &raw mut buffer)
        };
        display.check(status, "vaCreateBuffer")?;
        self.buffers.push(buffer);
        Ok(())
    }

    /// Starts to decode into the surface, or to encode what it holds.
    pub(super) fn run(mut self, surface: VASurfaceID) -> Result<()> {
        let (display, context) = (self.display, self.context);
        // SAFETY: context and surface belong to this display.
        let begun = unsafe { (display.functions.begin_picture)(display.raw, context, surface) };
        display.check(begun, "vaBeginPicture")?;
        // SAFETY: the buffers belong to the context, and a picture was begun. It has to be ended whatever happens.
        let (rendered, ended) = unsafe {
            let count = signed(self.buffers.len());
            (
                (display.functions.render_picture)(display.raw, context, self.buffers.as_mut_ptr(), count),
                (display.functions.end_picture)(display.raw, context),
            )
        };
        display.check(rendered, "vaRenderPicture")?;
        display.check(ended, "vaEndPicture")
    }
}

impl Drop for Commands<'_> {
    fn drop(&mut self) {
        let display = self.display;
        for &buffer in &self.buffers {
            // SAFETY: the buffer was made on this display and is destroyed once; the driver has read it by then.
            unsafe { (display.functions.destroy_buffer)(display.raw, buffer) };
        }
    }
}

/// The driver of Intel ends its name with the build in parentheses, which are empty in most distributions.
fn without_empty_build(text: &str) -> &str {
    let text = text.trim();
    text.strip_suffix("()").map_or(text, str::trim_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_drivers() {
        assert_eq!(
            without_empty_build("Intel iHD driver - 26.1.2 ()"),
            "Intel iHD driver - 26.1.2"
        );
        assert_eq!(
            without_empty_build("Intel iHD driver - 24.1.0 (abc)"),
            "Intel iHD driver - 24.1.0 (abc)"
        );
    }

    #[test]
    fn places_of_planes_come_from_the_image() {
        let mut image = VAImage::zeroed();
        image.format.fourcc = VA_FOURCC_P010;
        image.offsets = [0, 640, 0];
        image.pitches = [64, 32, 0];
        assert_eq!(format_of(&image), Some(Format::P010));
        let picture = mapped(&image, &[], Format::P010);
        assert_eq!((picture.luma.offset, picture.luma.pitch), (0, 64));
        assert_eq!((picture.chroma.offset, picture.chroma.pitch), (640, 32));
        image.format.fourcc = 0;
        assert_eq!(format_of(&image), None);
    }
}
