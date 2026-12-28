//! One decoder of `VideoToolbox` and its pictures. All calls that need `unsafe` are here.

use std::{ffi::c_void, ptr, slice, sync::Arc, time::Duration};

use super::{
    ffi::{
        ASSURE_MEMORY_NOW, CFArrayCreate, CFRelease, CFTypeRef, CMBlockBufferCreateWithMemoryBlock,
        CMBlockBufferReplaceDataBytes, CMSampleBufferCreateReady, CMTime,
        CMVideoFormatDescriptionCreateFromH264ParameterSets, CMVideoFormatDescriptionCreateFromHEVCParameterSets,
        CODEC_H264, CODEC_HEVC, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
        CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType,
        CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferRef,
        CVPixelBufferUnlockBaseAddress, DECODE_ASYNCHRONOUSLY, LOCK_READ_ONLY, OSStatus, OutputCallbackRecord,
        PIXELS_8, PIXELS_10, VTDecompressionSessionCreate, VTDecompressionSessionDecodeFrame,
        VTDecompressionSessionInvalidate, VTDecompressionSessionRef, VTDecompressionSessionWaitForAsynchronousFrames,
        VTIsHardwareDecodeSupported, kCFBooleanTrue, kCFTypeArrayCallBacks, kCVPixelBufferPixelFormatTypeKey,
        kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
    },
    objects::{Owned, Slot, check, dictionary, number},
};
use crate::{
    decoders::common::{
        accelerated::{FrameShape, ShownPicture},
        error::Result,
        media::Frame,
    },
    hw::{
        decoder::refused,
        frames::{Format, MappedPicture, PlanePlace},
        sets::Family,
    },
};

/// Bytes of the length in front of every unit.
const UNIT_LENGTH_SIZE: i32 = 4;
/// A picture that takes longer never comes.
const LONGEST_WAIT: Duration = Duration::from_secs(5);

/// Asks for the format of the stream itself, as every format of the depth is welcome.
fn picture_attributes(format: Format) -> Result<Owned> {
    let formats = match format {
        Format::Nv12 => PIXELS_8,
        Format::P010 => PIXELS_10,
    };
    let mut numbers = Vec::new();
    for format in formats {
        numbers.push(number(format)?);
    }
    let values: Vec<CFTypeRef> = numbers.iter().map(Owned::get).collect();
    // SAFETY: the values are valid objects, which the array holds itself, and the key is a constant of the system.
    unsafe {
        let array = CFArrayCreate(
            ptr::null(),
            values.as_ptr(),
            values.len() as isize,
            &raw const kCFTypeArrayCallBacks,
        );
        let array = Owned::new(array, "CFArrayCreate")?;
        dictionary(&[(kCVPixelBufferPixelFormatTypeKey, array.get())])
    }
}

fn description(family: Family, sets: &[Vec<u8>]) -> Result<Owned> {
    let pointers: Vec<*const u8> = sets.iter().map(Vec::as_ptr).collect();
    let sizes: Vec<usize> = sets.iter().map(Vec::len).collect();
    let mut description = ptr::null();
    // SAFETY: both lists have so many entries, and each size is that of its set.
    let status = unsafe {
        match family {
            Family::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                ptr::null(),
                sets.len(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                UNIT_LENGTH_SIZE,
                &raw mut description,
            ),
            Family::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                ptr::null(),
                sets.len(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                UNIT_LENGTH_SIZE,
                ptr::null(),
                &raw mut description,
            ),
        }
    };
    check(status, "parameter sets")?;
    // SAFETY: the call made it for us.
    unsafe { Owned::new(description, "parameter sets") }
}

/// A sample with its own copy of the units, each with its length in front.
fn sample(description: &Owned, units: &[u8]) -> Result<Owned> {
    let mut block = ptr::null_mut();
    // SAFETY: the system allocates the memory, as none is given.
    let status = unsafe {
        CMBlockBufferCreateWithMemoryBlock(
            ptr::null(),
            ptr::null_mut(),
            units.len(),
            ptr::null(),
            ptr::null(),
            0,
            units.len(),
            ASSURE_MEMORY_NOW,
            &raw mut block,
        )
    };
    check(status, "CMBlockBufferCreateWithMemoryBlock")?;
    // SAFETY: the call made it for us.
    let block = unsafe { Owned::new(block, "CMBlockBufferCreateWithMemoryBlock") }?;
    // SAFETY: the block has as many bytes as are copied.
    let status =
        unsafe { CMBlockBufferReplaceDataBytes(units.as_ptr().cast(), block.get().cast_mut(), 0, units.len()) };
    check(status, "CMBlockBufferReplaceDataBytes")?;
    let size = units.len();
    let mut sample = ptr::null_mut();
    // SAFETY: one sample with one size and without times; it holds the block and the description itself.
    let status = unsafe {
        CMSampleBufferCreateReady(
            ptr::null(),
            block.get().cast_mut(),
            description.get(),
            1,
            0,
            ptr::null(),
            1,
            &raw const size,
            &raw mut sample,
        )
    };
    check(status, "CMSampleBufferCreateReady")?;
    // SAFETY: the call made it for us.
    unsafe { Owned::new(sample, "CMSampleBufferCreateReady") }
}

unsafe extern "C" fn on_decoded(
    _session: *mut c_void,
    picture: *mut c_void,
    status: OSStatus,
    _flags: u32,
    image: CVPixelBufferRef,
    _time: CMTime,
    _duration: CMTime,
) {
    // SAFETY: `Session::decode` gave one reference away for this call, which comes once for every picture, and the picture is
    // valid during the call.
    unsafe { Slot::deliver(picture, status, image.cast_const()) };
}

/// Waits for a picture and copies it. `memory` is only room for its samples.
pub(super) fn read(slot: &Slot, shown: &ShownPicture, memory: &mut Vec<u8>) -> Result<Frame> {
    slot.wait(LONGEST_WAIT, |buffer| copy(buffer, shown, memory))
        .unwrap_or_else(|| Err(refused("a picture never came")))
}

fn copy(buffer: &Owned, shown: &ShownPicture, memory: &mut Vec<u8>) -> Result<Frame> {
    const PLANES: usize = 2;
    let buffer = buffer.get().cast_mut();
    // SAFETY: the buffer is valid.
    let (pixels, planes) = unsafe {
        (
            CVPixelBufferGetPixelFormatType(buffer),
            CVPixelBufferGetPlaneCount(buffer),
        )
    };
    let known = [(Format::Nv12, PIXELS_8), (Format::P010, PIXELS_10)];
    let mut known_formats = known
        .into_iter()
        .flat_map(|(format, [limited, full])| [(limited, (format, false)), (full, (format, true))]);
    let found = known_formats
        .find(|&(known, _)| known == pixels)
        .map(|(_, found)| found);
    let Some((format, full_range)) = found.filter(|_| planes == PLANES) else {
        return Err(refused("the driver decodes to another format than it was asked for"));
    };
    if full_range != shown.shape.color.full_range {
        return Err(refused("the driver changes the range of the samples"));
    }
    // SAFETY: the buffer is valid, and unlocked below.
    let status = unsafe { CVPixelBufferLockBaseAddress(buffer, LOCK_READ_ONLY) };
    check(status, "CVPixelBufferLockBaseAddress")?;
    memory.clear();
    let mut places = [PlanePlace { offset: 0, pitch: 0 }; PLANES];
    for (plane, place) in places.iter_mut().enumerate() {
        // SAFETY: the buffer is locked and has the plane, whose rows lie one behind the other.
        unsafe {
            let start = CVPixelBufferGetBaseAddressOfPlane(buffer, plane).cast::<u8>();
            let pitch = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane);
            let rows = CVPixelBufferGetHeightOfPlane(buffer, plane);
            *place = PlanePlace {
                offset: memory.len(),
                pitch,
            };
            if !start.is_null() {
                memory.extend_from_slice(slice::from_raw_parts(start, pitch * rows));
            }
        }
    }
    // SAFETY: the buffer is valid and was locked with the same flag.
    let (width, height) = unsafe {
        CVPixelBufferUnlockBaseAddress(buffer, LOCK_READ_ONLY);
        (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer))
    };
    let [luma, chroma] = places;
    let picture = MappedPicture {
        bytes: memory,
        format,
        luma,
        chroma,
    };
    let shape = &shown.shape;
    if (width, height) != (shape.width as usize, shape.height as usize) {
        return picture.shown_part(shown);
    }
    // what is not shown was cut off already
    picture.shown_part(&ShownPicture {
        shape: FrameShape {
            left: 0,
            top: 0,
            ..*shape
        },
        ..shown.clone()
    })
}

pub(super) fn is_supported(family: Family) -> bool {
    let codec = match family {
        Family::H264 => CODEC_H264,
        Family::Hevc => CODEC_HEVC,
    };
    // SAFETY: it only asks.
    unsafe { VTIsHardwareDecodeSupported(codec) != 0 }
}

pub(super) struct Session {
    session: VTDecompressionSessionRef,
    description: Owned,
}

// SAFETY: sessions of VideoToolbox may be used from any thread, and `&mut` keeps calls apart.
unsafe impl Send for Session {}

impl Session {
    pub(super) fn open(family: Family, sets: &[Vec<u8>], format: Format) -> Result<Self> {
        let description = description(family, sets)?;
        // SAFETY: constants of the system.
        let hardware_only = unsafe {
            dictionary(&[(
                kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                kCFBooleanTrue,
            )])
        }?;
        let attributes = picture_attributes(format)?;
        let callback = OutputCallbackRecord {
            callback: on_decoded,
            refcon: ptr::null_mut(),
        };
        let mut session = ptr::null_mut();
        // SAFETY: all objects are valid, and the record is copied.
        let status = unsafe {
            VTDecompressionSessionCreate(
                ptr::null(),
                description.get(),
                hardware_only.get(),
                attributes.get(),
                &raw const callback,
                &raw mut session,
            )
        };
        check(status, "VTDecompressionSessionCreate")?;
        if session.is_null() {
            return Err(refused("VideoToolbox gave no session"));
        }
        Ok(Self { session, description })
    }

    /// Starts to decode the units of one picture, each with its length in front.
    pub(super) fn decode(&mut self, units: &[u8]) -> Result<Arc<Slot>> {
        let sample = sample(&self.description, units)?;
        let slot = Arc::new(Slot::default());
        // SAFETY: the sample is valid, and the callback takes the reference that was given away.
        let status = unsafe {
            VTDecompressionSessionDecodeFrame(
                self.session,
                sample.get().cast_mut(),
                DECODE_ASYNCHRONOUSLY,
                slot.given_away(),
                ptr::null_mut(),
            )
        };
        // whether the callback came or will come after a failure is not documented, so the reference is not taken back
        check(status, "VTDecompressionSessionDecodeFrame")?;
        Ok(slot)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session is ours and nobody uses it after this; its pictures have references of their own.
        unsafe {
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            VTDecompressionSessionInvalidate(self.session);
            CFRelease(self.session);
        }
    }
}
