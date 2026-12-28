//! What only encoding needs of a device.

use std::{
    ffi::{c_int, c_void},
    ptr,
};

use super::{Commands, Context, Display, format_of, signed};
use crate::{
    decoders::common::error::Result,
    hw::{
        decoder::refused,
        frames::{Format, PlanePlace},
        plain::Plain,
        upload::TargetPicture,
        vaapi::{
            ffi::{
                VA_ATTRIB_NOT_SUPPORTED, VA_INVALID_ID, VA_STATUS_SUCCESS, VABufferID, VACodedBufferSegment,
                VAConfigAttrib, VAConfigAttribType, VAEncCodedBufferType, VAEncMiscParameterBufferType,
                VAEncMiscParameterTypeQualityLevel, VAEncPackedHeaderDataBufferType, VAEncPackedHeaderParameterBuffer,
                VAEncPackedHeaderParameterBufferType, VAEncPackedHeaderType, VAEntrypoint, VAProfile, VASurfaceID,
            },
            library::VAStatus,
        },
    },
};

impl Display {
    /// What the driver says about one ability of a profile, `None` when it says nothing.
    pub(in crate::hw::vaapi) fn attribute(
        &self,
        profile: VAProfile,
        entrypoint: VAEntrypoint,
        kind: VAConfigAttribType,
    ) -> Option<u32> {
        let mut attribute = VAConfigAttrib {
            type_: kind,
            value: VA_ATTRIB_NOT_SUPPORTED,
        };
        // SAFETY: there is one attribute, whose value the driver writes.
        let status = unsafe { (self.functions.attributes)(self.raw, profile, entrypoint, &raw mut attribute, 1) };
        let is_known = status == VA_STATUS_SUCCESS as VAStatus && attribute.value != VA_ATTRIB_NOT_SUPPORTED;
        is_known.then_some(attribute.value)
    }

    /// Room for `size` bytes that the encoder writes.
    pub(in crate::hw::vaapi) fn create_coded_buffer(&self, context: Context, size: u32) -> Result<VABufferID> {
        let mut buffer = VA_INVALID_ID;
        // SAFETY: the context belongs to this display; without data the content is left open.
        let status = unsafe {
            (self.functions.create_buffer)(
                self.raw,
                context.context,
                VAEncCodedBufferType,
                size,
                1,
                ptr::null_mut(),
                &raw mut buffer,
            )
        };
        self.check(status, "vaCreateBuffer")?;
        Ok(buffer)
    }

    /// The driver has to be done with it.
    pub(in crate::hw::vaapi) fn destroy_buffer(&self, buffer: VABufferID) {
        // SAFETY: the buffer was made on this display, and its owner gives it back once.
        unsafe { (self.functions.destroy_buffer)(self.raw, buffer) };
    }

    /// Copies what the encoder wrote, which is no more than `size` bytes when all is well.
    pub(in crate::hw::vaapi) fn coded_bytes(&self, buffer: VABufferID, size: u32) -> Result<Vec<u8>> {
        let mut memory = ptr::null_mut();
        // SAFETY: the buffer belongs to this display and is unmapped below.
        let status = unsafe { (self.functions.map_buffer)(self.raw, buffer, &raw mut memory) };
        self.check(status, "vaMapBuffer")?;
        // SAFETY: a mapped buffer of this kind begins with a segment, and stays until it is unmapped.
        let bytes = unsafe { segments(memory, size as usize) };
        // SAFETY: it was mapped above, and `bytes` is a copy.
        unsafe { (self.functions.unmap_buffer)(self.raw, buffer) };
        bytes
    }

    /// Lets `fill` write a picture of `size` to a surface that nothing uses.
    pub(in crate::hw::vaapi) fn fill_surface(
        &self,
        surface: VASurfaceID,
        size: (u32, u32),
        format: Format,
        fill: impl FnOnce(&mut TargetPicture<'_>) -> Result<()>,
    ) -> Result<()> {
        let of_surface = self.image_of(surface).ok();
        let of_surface = of_surface.filter(|image| format_of(&image.raw) == Some(format));
        let is_copy = of_surface.is_none();
        // the surface cannot be written as it lies in memory, only through a copy
        let image = of_surface.map_or_else(|| self.new_image(size, format), Ok)?;
        let mut memory = ptr::null_mut();
        // SAFETY: the buffer belongs to the image, which is unmapped before it is destroyed.
        let status = unsafe { (self.functions.map_buffer)(self.raw, image.raw.buf, &raw mut memory) };
        self.check(status, "vaMapBuffer")?;
        let filled = if memory.is_null() {
            Err(refused("vaMapBuffer gave no memory"))
        } else {
            // SAFETY: the driver mapped `data_size` bytes, which nobody else uses until the buffer is unmapped below.
            let bytes = unsafe { std::slice::from_raw_parts_mut(memory.cast::<u8>(), image.raw.data_size as usize) };
            let place = |plane: usize| PlanePlace {
                offset: image.raw.offsets.get(plane).map_or(0, |&offset| offset as usize),
                pitch: image.raw.pitches.get(plane).map_or(0, |&pitch| pitch as usize),
            };
            fill(&mut TargetPicture {
                bytes,
                format,
                size,
                luma: place(0),
                chroma: place(1),
            })
        };
        // SAFETY: it was mapped above, and `bytes` is not used any more.
        let status = unsafe { (self.functions.unmap_buffer)(self.raw, image.raw.buf) };
        filled?;
        self.check(status, "vaUnmapBuffer")?;
        if is_copy {
            let (width, height) = size;
            let start: c_int = 0;
            // SAFETY: surface and image belong to this display and have at least this size.
            let status = unsafe {
                (self.functions.put_image)(
                    self.raw,
                    surface,
                    image.raw.image_id,
                    start,
                    start,
                    width,
                    height,
                    start,
                    start,
                    width,
                    height,
                )
            };
            self.check(status, "vaPutImage")?;
        }
        Ok(())
    }
}

/// # Safety
///
/// `first` has to be null or the first of a list of segments as `va.h` describes it, all of which stay during the call.
unsafe fn segments(first: *const c_void, most: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut next = first.cast::<VACodedBufferSegment>();
    // SAFETY: the caller promises that every segment is valid.
    while let Some(segment) = unsafe { next.as_ref() } {
        let size = segment.size as usize;
        if size == 0 || segment.buf.is_null() {
            break;
        }
        if size > most - bytes.len() {
            return Err(refused("the driver wrote more than there is room for"));
        }
        // SAFETY: the segment has `size` bytes at `buf`.
        bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(segment.buf.cast::<u8>(), size) });
        next = segment.next.cast();
    }
    Ok(bytes)
}

impl Commands<'_> {
    /// A header that goes into the stream as it is: with a start code, with the bytes that keep it from looking like
    /// another one, and with an end that may lie within a byte.
    pub(in crate::hw::vaapi) fn add_header(
        &mut self,
        kind: VAEncPackedHeaderType,
        bytes: &[u8],
        bit_length: usize,
    ) -> Result<()> {
        let mut parameters = VAEncPackedHeaderParameterBuffer::zeroed();
        parameters.type_ = kind;
        parameters.bit_length = signed(bit_length) as u32;
        parameters.has_emulation_bytes = 1;
        self.add(VAEncPackedHeaderParameterBufferType, &parameters)?;
        self.add_bytes(VAEncPackedHeaderDataBufferType, bytes)
    }

    /// Tells the driver how much time to take, until it is told again: `VAEncMiscParameterBuffer` with a
    /// `VAEncMiscParameterBufferQualityLevel` behind it. It goes behind the first buffer, the settings of the sequence.
    pub(in crate::hw::vaapi) fn add_effort(&mut self, level: u32) -> Result<()> {
        const RESERVED: usize = 4;
        let words: [u32; 2 + RESERVED] = [VAEncMiscParameterTypeQualityLevel, level, 0, 0, 0, 0];
        let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_ne_bytes).collect();
        self.add_bytes(VAEncMiscParameterBufferType, &bytes)?;
        if let Some(behind) = self.buffers.get_mut(1..) {
            behind.rotate_right(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_put_together() {
        let (mut head, mut tail) = ([1_u8, 2, 3], [4_u8, 5]);
        let mut last = VACodedBufferSegment::zeroed();
        last.size = 2;
        last.buf = tail.as_mut_ptr().cast();
        let mut first = VACodedBufferSegment::zeroed();
        first.size = 3;
        first.buf = head.as_mut_ptr().cast();
        first.next = (&raw mut last).cast();
        // SAFETY: both segments and their bytes live until the end of the test.
        let read = |most| unsafe { segments((&raw const first).cast(), most) };
        assert_eq!(read(5).unwrap(), [1, 2, 3, 4, 5]);
        read(4).unwrap_err();
        // SAFETY: there is no segment.
        assert!(unsafe { segments(ptr::null(), 5) }.unwrap().is_empty());
    }
}
