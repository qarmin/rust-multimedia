//! One encoder of `VideoToolbox`. All calls for encoding that need `unsafe` are here.

use std::{ffi::c_void, ptr, slice, sync::Arc, time::Duration};

use super::{
    ffi::{
        CFRelease, CFStringRef, CFTypeRef, CMBlockBufferCopyDataBytes, CMBlockBufferGetDataLength,
        CMFormatDescriptionRef, CMSampleBufferGetDataBuffer, CMSampleBufferGetFormatDescription, CMSampleBufferRef,
        CMTime, CMVideoFormatDescriptionGetH264ParameterSetAtIndex, CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
        CODEC_H264, CODEC_HEVC, CVColorPrimariesGetStringForIntegerCodePoint, CVPixelBufferGetBaseAddressOfPlane,
        CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType,
        CVPixelBufferGetPlaneCount, CVPixelBufferLockBaseAddress, CVPixelBufferPoolCreatePixelBuffer,
        CVPixelBufferUnlockBaseAddress, CVTransferFunctionGetStringForIntegerCodePoint,
        CVYCbCrMatrixGetStringForIntegerCodePoint, OSStatus, PIXELS_8, PIXELS_10, VTCompressionSessionCompleteFrames,
        VTCompressionSessionCreate, VTCompressionSessionEncodeFrame, VTCompressionSessionGetPixelBufferPool,
        VTCompressionSessionInvalidate, VTCompressionSessionPrepareToEncodeFrames, VTCompressionSessionRef,
        VTSessionCopyProperty, VTSessionSetProperty, kCFBooleanFalse, kCFBooleanTrue, kCVPixelBufferPixelFormatTypeKey,
        kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_ColorPrimaries,
        kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxKeyFrameInterval,
        kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
        kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix,
        kVTEncodeFrameOptionKey_ForceKeyFrame, kVTProfileLevel_H264_Baseline_AutoLevel,
        kVTProfileLevel_H264_High_AutoLevel, kVTProfileLevel_HEVC_Main_AutoLevel,
        kVTProfileLevel_HEVC_Main10_AutoLevel, kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
    },
    objects::{Owned, Slot, check, dictionary, newer_constant, number},
};
use crate::{
    decoders::common::error::Result,
    encoders::common::{EncoderConfig, Look, Speed},
    hw::{
        decoder::refused,
        encoder::Planned,
        frames::{Format, PlanePlace},
        units::with_start_code,
        upload::{Samples, TargetPicture},
        written::Kind,
    },
};

/// An encoder that needs longer for a picture is stuck.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
/// An encoder that gives nothing for so long may wait for more pictures.
const PATIENCE: Duration = Duration::from_millis(200);
const PLANES: usize = 2;

unsafe extern "C" fn on_encoded(
    _session: *mut c_void,
    picture: *mut c_void,
    status: OSStatus,
    _flags: u32,
    sample: CMSampleBufferRef,
) {
    // SAFETY: `Compression::encode` gave one reference away for this call, which comes once for every picture, and the sample
    // is valid during the call.
    unsafe { Slot::deliver(picture, status, sample.cast_const()) };
}

/// How a session takes the quantiser of a picture.
enum Quantiser {
    /// As a property of the picture, with this name.
    OfPicture(CFTypeRef),
    /// As the smallest and the largest one, which count from the next picture on.
    Range { names: [CFTypeRef; 2], current: Option<u8> },
}

// SAFETY: the names are constants of the framework.
unsafe impl Send for Quantiser {}

pub(super) struct Compression {
    session: VTCompressionSessionRef,
    kind: Kind,
    format: Format,
    pixels: u32,
    size: (u32, u32),
    /// Of one picture, in seconds.
    duration: (u32, i32),
    quantiser: Quantiser,
    memory: Vec<u8>,
}

// SAFETY: sessions of VideoToolbox may be used from any thread, `&mut` keeps calls apart.
unsafe impl Send for Compression {}

/// The names of colours for the numbers of ITU-T H.273, where the system has one.
fn colors_of(codes: [u8; 3]) -> [Option<CFStringRef>; 3] {
    const UNKNOWN: u8 = 2;
    let functions = [
        CVColorPrimariesGetStringForIntegerCodePoint as unsafe extern "C" fn(i32) -> CFStringRef,
        CVTransferFunctionGetStringForIntegerCodePoint,
        CVYCbCrMatrixGetStringForIntegerCodePoint,
    ];
    let mut names = [None; 3];
    for ((name, function), code) in names.iter_mut().zip(functions).zip(codes) {
        if code != UNKNOWN {
            // SAFETY: the functions take any number and give a constant or nothing.
            *name = Some(unsafe { function(i32::from(code)) }).filter(|name| !name.is_null());
        }
    }
    names
}

impl Compression {
    pub(super) fn open(kind: Kind, config: &EncoderConfig, look: Look) -> Result<Self> {
        let format = Format::of_depth(config.bit_depth)?;
        let formats = match format {
            Format::Nv12 => PIXELS_8,
            Format::P010 => PIXELS_10,
        };
        let [limited, full] = formats;
        let pixels = if look.full_range { full } else { limited };
        let too_large = |_| refused("pictures or their duration are too large");
        let (width, height) = (
            i32::try_from(config.width).map_err(too_large)?,
            i32::try_from(config.height).map_err(too_large)?,
        );
        let rate = config.frame_duration;
        let duration = (rate.numerator, i32::try_from(rate.denominator).map_err(too_large)?);
        let codec = match kind {
            Kind::H264 => CODEC_H264,
            Kind::Hevc => CODEC_HEVC,
        };
        let pixels_wanted = number(pixels)?;
        let mut session = ptr::null_mut();
        // SAFETY: the keys are constants of the system and the values valid objects, which the session keeps as it needs them.
        // The callback uses nothing of the session.
        let status = unsafe {
            let hardware_only = dictionary(&[(
                kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
                kCFBooleanTrue,
            )])?;
            let attributes = dictionary(&[(kCVPixelBufferPixelFormatTypeKey, pixels_wanted.get())])?;
            VTCompressionSessionCreate(
                ptr::null(),
                width,
                height,
                codec,
                hardware_only.get(),
                attributes.get(),
                ptr::null(),
                on_encoded,
                ptr::null_mut(),
                &raw mut session,
            )
        };
        check(status, "VTCompressionSessionCreate")?;
        if session.is_null() {
            return Err(refused("VideoToolbox gave no session"));
        }
        let mut compression = Self {
            session,
            kind,
            format,
            pixels,
            size: (config.width, config.height),
            duration,
            quantiser: Quantiser::Range {
                names: [ptr::null(); 2],
                current: None,
            },
            memory: Vec::new(),
        };
        compression.quantiser = compression.way_of_quantiser()?;
        compression.describe(config, look)?;
        // SAFETY: the session is valid.
        let status = unsafe { VTCompressionSessionPrepareToEncodeFrames(session) };
        check(status, "VTCompressionSessionPrepareToEncodeFrames")?;
        Ok(compression)
    }

    /// # Safety
    ///
    /// `key` has to be the name of a property, and `value` an object of the kind that the property has.
    unsafe fn set(&self, key: CFStringRef, value: CFTypeRef, what: &str) -> Result<()> {
        // SAFETY: the session is valid, and the caller promises the rest.
        check(unsafe { VTSessionSetProperty(self.session, key, value) }, what)
    }

    fn way_of_quantiser(&self) -> Result<Quantiser> {
        // SAFETY: all are names of constants of the kind `CFStringRef`.
        let [is_supported, of_picture, smallest, largest] = unsafe {
            [
                newer_constant(c"kVTCompressionPropertyKey_SupportsBaseFrameQP"),
                newer_constant(c"kVTEncodeFrameOptionKey_BaseFrameQP"),
                newer_constant(c"kVTCompressionPropertyKey_MinAllowedFrameQP"),
                newer_constant(c"kVTCompressionPropertyKey_MaxAllowedFrameQP"),
            ]
        };
        if let (Some(is_supported), Some(of_picture)) = (is_supported, of_picture)
            && self.has(is_supported)
        {
            return Ok(Quantiser::OfPicture(of_picture));
        }
        match (smallest, largest) {
            (Some(smallest), Some(largest)) => Ok(Quantiser::Range {
                names: [smallest, largest],
                current: None,
            }),
            _ => Err(refused("this version of macOS takes no quantiser")),
        }
    }

    /// Whether a property that is a truth value is there and true.
    fn has(&self, key: CFStringRef) -> bool {
        let mut value: CFTypeRef = ptr::null();
        // SAFETY: the session is valid, the key is the name of a property, and there is a place for one object, which is given
        // away with the call.
        unsafe {
            let status = VTSessionCopyProperty(self.session, key, ptr::null(), (&raw mut value).cast());
            let value = Owned::new(value, "VTSessionCopyProperty");
            status == 0 && value.is_ok_and(|value| ptr::eq(value.get(), kCFBooleanTrue))
        }
    }

    fn describe(&self, config: &EncoderConfig, look: Look) -> Result<()> {
        let interval = number(config.keyframe_interval.clamp(1, i32::MAX.cast_unsigned()))?;
        let rate = config.frame_duration;
        let pictures_per_second =
            number((rate.denominator / rate.numerator.max(1)).clamp(1, i32::MAX.cast_unsigned()))?;
        let colors = look.color_codes.map(colors_of).unwrap_or_default();
        // SAFETY: all keys are names of properties, and the values are of the kinds that their descriptions name.
        unsafe {
            let profile = match self.kind {
                Kind::H264 if config.for_old_players => kVTProfileLevel_H264_Baseline_AutoLevel,
                Kind::H264 => kVTProfileLevel_H264_High_AutoLevel,
                Kind::Hevc if config.bit_depth > 8 => kVTProfileLevel_HEVC_Main10_AutoLevel,
                Kind::Hevc => kVTProfileLevel_HEVC_Main_AutoLevel,
            };
            self.set(kVTCompressionPropertyKey_ProfileLevel, profile, "the profile")?;
            self.set(
                kVTCompressionPropertyKey_AllowFrameReordering,
                kCFBooleanFalse,
                "the order of pictures",
            )?;
            self.set(
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                interval.get(),
                "the distance of key pictures",
            )?;
            let color_keys = [
                kVTCompressionPropertyKey_ColorPrimaries,
                kVTCompressionPropertyKey_TransferFunction,
                kVTCompressionPropertyKey_YCbCrMatrix,
            ];
            for (key, name) in color_keys.into_iter().zip(colors) {
                if let Some(name) = name {
                    self.set(key, name, "the colours")?;
                }
            }
            let open_groups = newer_constant(c"kVTCompressionPropertyKey_AllowOpenGOP");
            let speed = newer_constant(c"kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality");
            let wishes = [
                (Some(kVTCompressionPropertyKey_RealTime), kCFBooleanFalse),
                (
                    Some(kVTCompressionPropertyKey_ExpectedFrameRate),
                    pictures_per_second.get(),
                ),
                (open_groups, kCFBooleanFalse),
                (speed.filter(|_| config.speed == Speed::Fast), kCFBooleanTrue),
            ];
            for (key, value) in wishes {
                if let Some(key) = key {
                    // encoders without the property have nothing to change
                    let _ = VTSessionSetProperty(self.session, key, value);
                }
            }
        }
        Ok(())
    }

    /// Time of the start of a picture.
    fn time(&self, number: u64) -> CMTime {
        let (numerator, denominator) = self.duration;
        let value = number.saturating_mul(u64::from(numerator));
        CMTime::new(i64::try_from(value).unwrap_or(i64::MAX), denominator)
    }

    /// A picture in the memory of the encoder.
    fn upload(&mut self, samples: Samples<'_>) -> Result<Owned> {
        let mut buffer = ptr::null_mut();
        // SAFETY: the session is valid, its pool belongs to it, and what the pool makes is given away.
        let buffer = unsafe {
            let pool = VTCompressionSessionGetPixelBufferPool(self.session);
            if pool.is_null() {
                return Err(refused("the encoder has no memory for pictures"));
            }
            let status = CVPixelBufferPoolCreatePixelBuffer(ptr::null(), pool, &raw mut buffer);
            check(status, "CVPixelBufferPoolCreatePixelBuffer")?;
            Owned::new(buffer, "CVPixelBufferPoolCreatePixelBuffer")?
        };
        let raw = buffer.get().cast_mut();
        // SAFETY: the buffer is valid.
        let (pixels, planes) = unsafe { (CVPixelBufferGetPixelFormatType(raw), CVPixelBufferGetPlaneCount(raw)) };
        if pixels != self.pixels || planes != PLANES {
            return Err(refused("the encoder wants pictures of another format"));
        }
        let rows = [self.size.1 as usize, self.size.1 as usize / 2];
        let mut places = [PlanePlace { offset: 0, pitch: 0 }; PLANES];
        let mut length = 0;
        for (plane, (place, rows)) in places.iter_mut().zip(rows).enumerate() {
            // SAFETY: the buffer is valid and has the plane.
            let (pitch, rows_there) = unsafe {
                (
                    CVPixelBufferGetBytesPerRowOfPlane(raw, plane),
                    CVPixelBufferGetHeightOfPlane(raw, plane),
                )
            };
            if rows_there < rows {
                return Err(refused("the encoder wants smaller pictures"));
            }
            *place = PlanePlace { offset: length, pitch };
            length += pitch * rows;
        }
        let [luma, chroma] = places;
        self.memory.resize(length, 0);
        TargetPicture {
            bytes: &mut self.memory,
            format: self.format,
            size: self.size,
            luma,
            chroma,
        }
        .fill(samples)?;
        // SAFETY: the buffer is valid, and unlocked below.
        let status = unsafe { CVPixelBufferLockBaseAddress(raw, 0) };
        check(status, "CVPixelBufferLockBaseAddress")?;
        let mut is_whole = true;
        for (plane, (place, rows)) in places.into_iter().zip(rows).enumerate() {
            let Some(samples) = self.memory.get(place.offset..place.offset + place.pitch * rows) else {
                is_whole = false;
                continue;
            };
            // SAFETY: the buffer is locked, and the plane has at least so many rows of this pitch, one behind the other.
            unsafe {
                let start = CVPixelBufferGetBaseAddressOfPlane(raw, plane).cast_mut().cast::<u8>();
                if start.is_null() {
                    is_whole = false;
                } else {
                    ptr::copy_nonoverlapping(samples.as_ptr(), start, samples.len());
                }
            }
        }
        // SAFETY: the buffer is valid and was locked with the same flag.
        let status = unsafe { CVPixelBufferUnlockBaseAddress(raw, 0) };
        check(status, "CVPixelBufferUnlockBaseAddress")?;
        if is_whole {
            Ok(buffer)
        } else {
            Err(refused("the memory of the encoder cannot be written"))
        }
    }

    pub(super) fn encode(&mut self, samples: Samples<'_>, picture: &Planned) -> Result<Arc<Slot>> {
        let buffer = self.upload(samples)?;
        let qp = number(u32::from(picture.qp))?;
        let mut wishes = Vec::new();
        if picture.is_key() {
            // SAFETY: constants of the system.
            wishes.push(unsafe { (kVTEncodeFrameOptionKey_ForceKeyFrame, kCFBooleanTrue) });
        }
        match self.quantiser {
            Quantiser::OfPicture(name) => wishes.push((name, qp.get())),
            Quantiser::Range { current, .. } if current == Some(picture.qp) => {}
            Quantiser::Range { names, .. } => {
                for name in names {
                    // SAFETY: both are names of properties that are numbers.
                    unsafe { self.set(name, qp.get(), "the quantiser") }?;
                }
                self.quantiser = Quantiser::Range {
                    names,
                    current: Some(picture.qp),
                };
            }
        }
        // SAFETY: constants of the system, and an object that lives until the end of this function.
        let wishes = unsafe { dictionary(&wishes) }?;
        let slot = Arc::new(Slot::default());
        // SAFETY: session, picture and wishes are valid, and the callback takes the reference that is given away.
        let status = unsafe {
            VTCompressionSessionEncodeFrame(
                self.session,
                buffer.get().cast_mut(),
                self.time(picture.number),
                CMTime::NONE,
                wishes.get(),
                slot.given_away(),
                ptr::null_mut(),
            )
        };
        // whether the callback came or will come after a failure is not documented, so the reference is not taken back
        check(status, "VTCompressionSessionEncodeFrame")?;
        Ok(slot)
    }

    /// Waits for a picture. Its units have start codes, and the parameter sets come first.
    pub(super) fn read(&mut self, slot: &Slot) -> Result<Vec<u8>> {
        let kind = self.kind;
        if let Some(picture) = slot.wait(PATIENCE, |sample| units_of(kind, sample)) {
            return picture;
        }
        // SAFETY: the session is valid.
        let status = unsafe { VTCompressionSessionCompleteFrames(self.session, CMTime::NONE) };
        check(status, "VTCompressionSessionCompleteFrames")?;
        slot.wait(LONGEST_WAIT, |sample| units_of(kind, sample))
            .unwrap_or_else(|| Err(refused("the encoder is stuck")))
    }
}

impl Drop for Compression {
    fn drop(&mut self) {
        // SAFETY: the session is ours and nobody uses it after this; what it made has references of its own.
        unsafe {
            VTCompressionSessionCompleteFrames(self.session, CMTime::NONE);
            VTCompressionSessionInvalidate(self.session);
            CFRelease(self.session);
        }
    }
}

/// The parameter sets of a stream with start codes.
fn sets_of(kind: Kind, description: CMFormatDescriptionRef) -> Result<Vec<u8>> {
    /// As many as there are sets of one kind for HEVC at most, and far more than encoders write.
    const MOST_SETS: usize = 16;
    const UNIT_LENGTH_SIZE: i32 = 4;
    let set_at = match kind {
        Kind::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
        Kind::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
    };
    let mut sets = Vec::new();
    let mut count = 1;
    let mut index = 0;
    while index < count {
        let (mut set, mut size, mut length_size) = (ptr::null(), 0, 0);
        // SAFETY: the caller has a valid description, which holds the set, and there is a place for every answer.
        let status = unsafe {
            set_at(
                description,
                index,
                &raw mut set,
                &raw mut size,
                &raw mut count,
                &raw mut length_size,
            )
        };
        check(status, "the parameter sets of the encoder")?;
        if set.is_null() || count > MOST_SETS || length_size != UNIT_LENGTH_SIZE {
            return Err(refused("the encoder describes its stream in an unknown way"));
        }
        // SAFETY: the set has so many bytes, and lives as long as the description.
        sets.extend(with_start_code(unsafe { slice::from_raw_parts(set, size) }));
        index += 1;
    }
    Ok(sets)
}

fn units_of(kind: Kind, sample: &Owned) -> Result<Vec<u8>> {
    let sample = sample.get().cast_mut();
    // SAFETY: the sample is valid, and holds both.
    let (description, block) = unsafe {
        (
            CMSampleBufferGetFormatDescription(sample),
            CMSampleBufferGetDataBuffer(sample),
        )
    };
    if description.is_null() || block.is_null() {
        return Err(refused("the encoder gave an empty picture"));
    }
    let mut stream = sets_of(kind, description)?;
    // SAFETY: the block is valid.
    let mut bytes = vec![0; unsafe { CMBlockBufferGetDataLength(block) }];
    // SAFETY: there is room for all bytes of the block.
    let status = unsafe { CMBlockBufferCopyDataBytes(block, 0, bytes.len(), bytes.as_mut_ptr().cast()) };
    check(status, "CMBlockBufferCopyDataBytes")?;
    let mut rest = bytes.as_slice();
    while !rest.is_empty() {
        let unit = rest.split_first_chunk().and_then(|(length, behind)| {
            let length = u32::from_be_bytes(*length) as usize;
            behind.split_at_checked(length)
        });
        let (unit, behind) = unit.ok_or_else(|| refused("the encoder wrote a broken unit"))?;
        stream.extend(with_start_code(unit));
        rest = behind;
    }
    Ok(stream)
}
