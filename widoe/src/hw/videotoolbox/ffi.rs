//! The parts of Core Foundation, Core Media, Core Video and `VideoToolbox` in use, declared by hand after the documentation of
//! Apple. All are parts of macOS.

use std::ffi::{c_char, c_void};

pub(super) type OSStatus = i32;
pub(super) type CFTypeRef = *const c_void;
pub(super) type CFAllocatorRef = *const c_void;
pub(super) type CFArrayRef = *const c_void;
pub(super) type CFDictionaryRef = *const c_void;
pub(super) type CFStringRef = *const c_void;
pub(super) type CMFormatDescriptionRef = *const c_void;
pub(super) type CMBlockBufferRef = *mut c_void;
pub(super) type CMSampleBufferRef = *mut c_void;
pub(super) type CVPixelBufferRef = *mut c_void;
pub(super) type CVPixelBufferPoolRef = *mut c_void;
pub(super) type VTDecompressionSessionRef = *mut c_void;
pub(super) type VTCompressionSessionRef = *mut c_void;

/// `kCMVideoCodecType_H264` and the like.
pub(super) const CODEC_H264: u32 = u32::from_be_bytes(*b"avc1");
pub(super) const CODEC_HEVC: u32 = u32::from_be_bytes(*b"hvc1");
/// `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange` and `...FullRange`.
pub(super) const PIXELS_8: [u32; 2] = [u32::from_be_bytes(*b"420v"), u32::from_be_bytes(*b"420f")];
/// `kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange` and `...FullRange`, with the bits in the upper part of 16.
pub(super) const PIXELS_10: [u32; 2] = [u32::from_be_bytes(*b"x420"), u32::from_be_bytes(*b"xf20")];

/// `RTLD_DEFAULT`
pub(super) const ANY_LIBRARY: *mut c_void = std::ptr::without_provenance_mut(usize::MAX - 1);
/// `kCFNumberSInt32Type`
pub(super) const CF_NUMBER_SINT32: isize = 3;
/// `kCVPixelBufferLock_ReadOnly`
pub(super) const LOCK_READ_ONLY: u64 = 1;
/// `kCMBlockBufferAssureMemoryNowFlag`
pub(super) const ASSURE_MEMORY_NOW: u32 = 1;
/// `kVTDecodeFrame_EnableAsynchronousDecompression`
pub(super) const DECODE_ASYNCHRONOUSLY: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CMTime {
    pub(super) value: i64,
    pub(super) timescale: i32,
    pub(super) flags: u32,
    pub(super) epoch: i64,
}

pub(super) type OutputCallback = unsafe extern "C" fn(
    decompression_refcon: *mut c_void,
    source_frame_refcon: *mut c_void,
    status: OSStatus,
    info_flags: u32,
    image_buffer: CVPixelBufferRef,
    presentation_time: CMTime,
    presentation_duration: CMTime,
);

/// `kCMTimeFlags_Valid`
const TIME_IS_VALID: u32 = 1;

impl CMTime {
    /// `kCMTimeInvalid`, which stands for "all" and "unknown".
    pub(super) const NONE: Self = Self {
        value: 0,
        timescale: 0,
        flags: 0,
        epoch: 0,
    };

    pub(super) const fn new(value: i64, timescale: i32) -> Self {
        Self {
            value,
            timescale,
            flags: TIME_IS_VALID,
            epoch: 0,
        }
    }
}

pub(super) type CompressionOutputCallback = unsafe extern "C" fn(
    compression_refcon: *mut c_void,
    source_frame_refcon: *mut c_void,
    status: OSStatus,
    info_flags: u32,
    sample: CMSampleBufferRef,
);

/// `VTDecompressionOutputCallbackRecord`
#[repr(C)]
pub(super) struct OutputCallbackRecord {
    pub(super) callback: OutputCallback,
    pub(super) refcon: *mut c_void,
}

/// `CFDictionaryKeyCallBacks` and the like, of which only the addresses are passed on.
#[repr(C)]
pub(super) struct CallBacks {
    _private: [u8; 0],
}

// of the C library, which every program has
unsafe extern "C" {
    pub(super) fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub(super) static kCFBooleanFalse: CFTypeRef;
    pub(super) static kCFBooleanTrue: CFTypeRef;
    pub(super) static kCFTypeArrayCallBacks: CallBacks;
    pub(super) static kCFTypeDictionaryKeyCallBacks: CallBacks;
    pub(super) static kCFTypeDictionaryValueCallBacks: CallBacks;
    pub(super) fn CFRelease(object: CFTypeRef);
    pub(super) fn CFRetain(object: CFTypeRef) -> CFTypeRef;
    pub(super) fn CFNumberCreate(allocator: CFAllocatorRef, kind: isize, value: *const c_void) -> CFTypeRef;
    pub(super) fn CFArrayCreate(
        allocator: CFAllocatorRef,
        values: *const CFTypeRef,
        count: isize,
        callbacks: *const CallBacks,
    ) -> CFArrayRef;
    pub(super) fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const CallBacks,
        value_callbacks: *const CallBacks,
    ) -> CFDictionaryRef;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    pub(super) fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFAllocatorRef,
        count: usize,
        sets: *const *const u8,
        sizes: *const usize,
        unit_length_size: i32,
        out: *mut CMFormatDescriptionRef,
    ) -> OSStatus;
    pub(super) fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        allocator: CFAllocatorRef,
        count: usize,
        sets: *const *const u8,
        sizes: *const usize,
        unit_length_size: i32,
        extensions: CFDictionaryRef,
        out: *mut CMFormatDescriptionRef,
    ) -> OSStatus;
    pub(super) fn CMBlockBufferCreateWithMemoryBlock(
        allocator: CFAllocatorRef,
        memory: *mut c_void,
        block_length: usize,
        block_allocator: CFAllocatorRef,
        custom_source: *const c_void,
        offset: usize,
        data_length: usize,
        flags: u32,
        out: *mut CMBlockBufferRef,
    ) -> OSStatus;
    pub(super) fn CMBlockBufferReplaceDataBytes(
        source: *const c_void,
        block: CMBlockBufferRef,
        offset: usize,
        length: usize,
    ) -> OSStatus;
    pub(super) fn CMSampleBufferCreateReady(
        allocator: CFAllocatorRef,
        data: CMBlockBufferRef,
        format: CMFormatDescriptionRef,
        samples: isize,
        timing_entries: isize,
        timing: *const c_void,
        size_entries: isize,
        sizes: *const usize,
        out: *mut CMSampleBufferRef,
    ) -> OSStatus;
    pub(super) fn CMSampleBufferGetDataBuffer(sample: CMSampleBufferRef) -> CMBlockBufferRef;
    pub(super) fn CMSampleBufferGetFormatDescription(sample: CMSampleBufferRef) -> CMFormatDescriptionRef;
    pub(super) fn CMBlockBufferGetDataLength(block: CMBlockBufferRef) -> usize;
    pub(super) fn CMBlockBufferCopyDataBytes(
        block: CMBlockBufferRef,
        offset: usize,
        length: usize,
        destination: *mut c_void,
    ) -> OSStatus;
    pub(super) fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        format: CMFormatDescriptionRef,
        index: usize,
        set: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        unit_length_size: *mut i32,
    ) -> OSStatus;
    pub(super) fn CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
        format: CMFormatDescriptionRef,
        index: usize,
        set: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        unit_length_size: *mut i32,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    pub(super) static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    pub(super) fn CVPixelBufferPoolCreatePixelBuffer(
        allocator: CFAllocatorRef,
        pool: CVPixelBufferPoolRef,
        out: *mut CVPixelBufferRef,
    ) -> i32;
    pub(super) fn CVColorPrimariesGetStringForIntegerCodePoint(code: i32) -> CFStringRef;
    pub(super) fn CVTransferFunctionGetStringForIntegerCodePoint(code: i32) -> CFStringRef;
    pub(super) fn CVYCbCrMatrixGetStringForIntegerCodePoint(code: i32) -> CFStringRef;
    pub(super) fn CVPixelBufferLockBaseAddress(buffer: CVPixelBufferRef, flags: u64) -> i32;
    pub(super) fn CVPixelBufferUnlockBaseAddress(buffer: CVPixelBufferRef, flags: u64) -> i32;
    pub(super) fn CVPixelBufferGetPixelFormatType(buffer: CVPixelBufferRef) -> u32;
    pub(super) fn CVPixelBufferGetPlaneCount(buffer: CVPixelBufferRef) -> usize;
    pub(super) fn CVPixelBufferGetWidth(buffer: CVPixelBufferRef) -> usize;
    pub(super) fn CVPixelBufferGetHeight(buffer: CVPixelBufferRef) -> usize;
    pub(super) fn CVPixelBufferGetHeightOfPlane(buffer: CVPixelBufferRef, plane: usize) -> usize;
    pub(super) fn CVPixelBufferGetBaseAddressOfPlane(buffer: CVPixelBufferRef, plane: usize) -> *const c_void;
    pub(super) fn CVPixelBufferGetBytesPerRowOfPlane(buffer: CVPixelBufferRef, plane: usize) -> usize;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    pub(super) static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFStringRef;
    pub(super) fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
    pub(super) fn VTDecompressionSessionCreate(
        allocator: CFAllocatorRef,
        format: CMFormatDescriptionRef,
        decoder_specification: CFDictionaryRef,
        image_buffer_attributes: CFDictionaryRef,
        callback: *const OutputCallbackRecord,
        out: *mut VTDecompressionSessionRef,
    ) -> OSStatus;
    pub(super) fn VTDecompressionSessionDecodeFrame(
        session: VTDecompressionSessionRef,
        sample: CMSampleBufferRef,
        flags: u32,
        source_frame_refcon: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    pub(super) fn VTDecompressionSessionWaitForAsynchronousFrames(session: VTDecompressionSessionRef) -> OSStatus;
    pub(super) fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    pub(super) static kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_RealTime: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_ColorPrimaries: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_TransferFunction: CFStringRef;
    pub(super) static kVTCompressionPropertyKey_YCbCrMatrix: CFStringRef;
    pub(super) static kVTProfileLevel_H264_Baseline_AutoLevel: CFStringRef;
    pub(super) static kVTProfileLevel_H264_High_AutoLevel: CFStringRef;
    pub(super) static kVTProfileLevel_HEVC_Main_AutoLevel: CFStringRef;
    pub(super) static kVTProfileLevel_HEVC_Main10_AutoLevel: CFStringRef;
    pub(super) static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
    pub(super) fn VTCompressionSessionCreate(
        allocator: CFAllocatorRef,
        width: i32,
        height: i32,
        codec: u32,
        encoder_specification: CFDictionaryRef,
        source_attributes: CFDictionaryRef,
        compressed_allocator: CFAllocatorRef,
        callback: CompressionOutputCallback,
        refcon: *mut c_void,
        out: *mut VTCompressionSessionRef,
    ) -> OSStatus;
    pub(super) fn VTSessionSetProperty(session: *mut c_void, key: CFStringRef, value: CFTypeRef) -> OSStatus;
    pub(super) fn VTSessionCopyProperty(
        session: *mut c_void,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        out: *mut c_void,
    ) -> OSStatus;
    pub(super) fn VTCompressionSessionPrepareToEncodeFrames(session: VTCompressionSessionRef) -> OSStatus;
    pub(super) fn VTCompressionSessionGetPixelBufferPool(session: VTCompressionSessionRef) -> CVPixelBufferPoolRef;
    pub(super) fn VTCompressionSessionEncodeFrame(
        session: VTCompressionSessionRef,
        image: CVPixelBufferRef,
        presentation_time: CMTime,
        duration: CMTime,
        frame_properties: CFDictionaryRef,
        source_frame_refcon: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    pub(super) fn VTCompressionSessionCompleteFrames(session: VTCompressionSessionRef, until: CMTime) -> OSStatus;
    pub(super) fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
}
