//! One session of NVENC with its buffers. All calls that need `unsafe` are here.

use std::{
    ffi::{CStr, c_void},
    ptr, slice,
};

use super::{
    library::{API_VERSION, Handle, Status, Table, table, version},
    settings::{Kind, Parameters, is_same},
};
use crate::{
    decoders::common::error::{Error, Result},
    hw::{
        decoder::refused,
        frames::{Format, PlanePlace},
        nvidia::{
            cuda::Device,
            ffi::{
                _NV_ENC_CAPS, GUID, NV_ENC_BUFFER_FORMAT, NV_ENC_BUFFER_FORMAT_NV12, NV_ENC_BUFFER_FORMAT_YUV420_10BIT,
                NV_ENC_CAPS_PARAM, NV_ENC_CONFIG, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_INPUT_BUFFER,
                NV_ENC_DEVICE_TYPE_CUDA, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_INPUT_BUFFER,
                NV_ENC_OPEN_ENCODE_SESSIONEX_PARAMS, NV_ENC_PIC_FLAG_EOS, NV_ENC_PIC_FLAG_FORCEIDR, NV_ENC_PIC_PARAMS,
                NV_ENC_PIC_STRUCT_FRAME, NV_ENC_PRESET_CONFIG, NV_ENC_RECONFIGURE_PARAMS,
                NV_ENC_SEQUENCE_PARAM_PAYLOAD, NV_ENC_SUCCESS, NV_ENC_TUNING_INFO_HIGH_QUALITY,
            },
        },
        plain::Plain,
        upload::TargetPicture,
    },
};

/// `NV_MAX_SEQ_HDR_LEN`
const LONGEST_HEADERS: usize = 512;

/// The buffers of a picture in flight.
struct Slot {
    input: *mut c_void,
    /// Null until the driver has made it.
    output: *mut c_void,
}

// SAFETY: the pointers are names that the driver gave, only used in calls with the session that owns them.
unsafe impl Send for Slot {}

pub(super) struct Session {
    table: &'static Table,
    handle: Handle,
    format: Format,
    size: (u32, u32),
    slots: Vec<Slot>,
    has_encoded: bool,
    /// The session works in its context, so it goes last.
    _device: Device,
}

// SAFETY: NVENC lets a session be used from any thread, and `&mut` or the single owner keeps calls apart.
unsafe impl Send for Session {}

const fn buffer_format(format: Format) -> NV_ENC_BUFFER_FORMAT {
    match format {
        Format::Nv12 => NV_ENC_BUFFER_FORMAT_NV12,
        Format::P010 => NV_ENC_BUFFER_FORMAT_YUV420_10BIT,
    }
}

fn missing() -> Error {
    refused("a buffer is missing")
}

impl Session {
    /// The size and the format are those of the pictures to come.
    pub(super) fn open(device: &Device, format: Format, size: (u32, u32)) -> Result<Self> {
        let table = table()?;
        let device = device.share()?;
        let mut parameters = NV_ENC_OPEN_ENCODE_SESSIONEX_PARAMS::zeroed();
        parameters.version = version::SESSION;
        parameters.deviceType = NV_ENC_DEVICE_TYPE_CUDA;
        parameters.device = device.context();
        parameters.apiVersion = API_VERSION;
        let mut handle = ptr::null_mut();
        // SAFETY: the context is valid, and the session keeps its device.
        let status = unsafe { (table.open)(&raw mut parameters, &raw mut handle) };
        let session = Self {
            table,
            handle,
            format,
            size,
            slots: Vec::new(),
            has_encoded: false,
            _device: device,
        };
        // a session that could not be opened has a handle too, which has to be closed
        session.check(status, "nvEncOpenEncodeSessionEx")?;
        if session.handle.is_null() {
            return Err(refused("NVENC gave no session"));
        }
        Ok(session)
    }

    fn check(&self, status: Status, what: &str) -> Result<()> {
        if status == NV_ENC_SUCCESS {
            return Ok(());
        }
        let text = if self.handle.is_null() {
            ptr::null()
        } else {
            // SAFETY: the session exists.
            unsafe { (self.table.last_error)(self.handle) }
        };
        if text.is_null() {
            return Err(refused(format_args!("{what}: error {status}")));
        }
        // SAFETY: the text ends with a zero and stays as it is until the next call.
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        Err(refused(format_args!("{what}: error {status} {text}")))
    }

    pub(super) fn has(&self, kind: Kind) -> Result<bool> {
        let mut count = 0;
        // SAFETY: the session exists and the place for the count is valid.
        let status = unsafe { (self.table.codec_count)(self.handle, &raw mut count) };
        self.check(status, "nvEncGetEncodeGUIDCount")?;
        let mut codecs = vec![GUID::zeroed(); count as usize];
        let mut written = 0;
        // SAFETY: there is room for so many codecs.
        let status = unsafe { (self.table.codecs)(self.handle, codecs.as_mut_ptr(), count, &raw mut written) };
        self.check(status, "nvEncGetEncodeGUIDs")?;
        let mut codecs = codecs.iter().take(written as usize);
        Ok(codecs.any(|codec| is_same(codec, &kind.guid())))
    }

    /// One of `NV_ENC_CAPS_...`.
    pub(super) fn ability(&self, kind: Kind, ability: _NV_ENC_CAPS) -> Result<u32> {
        let mut question = NV_ENC_CAPS_PARAM::zeroed();
        question.version = version::CAPS;
        question.capsToQuery = ability;
        let mut answer = 0;
        // SAFETY: the session exists and the places are valid.
        let status = unsafe { (self.table.ability)(self.handle, kind.guid(), &raw mut question, &raw mut answer) };
        self.check(status, "nvEncGetEncodeCaps")?;
        Ok(u32::try_from(answer).unwrap_or(0))
    }

    pub(super) fn preset(&self, kind: Kind, preset: GUID) -> Result<NV_ENC_CONFIG> {
        let mut settings = NV_ENC_PRESET_CONFIG::zeroed();
        settings.version = version::PRESET;
        settings.presetCfg.version = version::CONFIG;
        // SAFETY: the session exists and the structures have the sizes that their versions tell.
        let status = unsafe {
            (self.table.preset)(
                self.handle,
                kind.guid(),
                preset,
                NV_ENC_TUNING_INFO_HIGH_QUALITY,
                &raw mut settings,
            )
        };
        self.check(status, "nvEncGetEncodePresetConfigEx")?;
        Ok(settings.presetCfg)
    }

    /// Makes an encoder of the session, with buffers for so many pictures at a time.
    pub(super) fn begin(&mut self, parameters: &mut Parameters, pictures: usize) -> Result<()> {
        parameters.initialize.encodeConfig = (&raw mut parameters.config).cast();
        // SAFETY: the driver copies what the structure points to.
        let status = unsafe { (self.table.initialize)(self.handle, &raw mut parameters.initialize) };
        parameters.initialize.encodeConfig = ptr::null_mut();
        self.check(status, "nvEncInitializeEncoder")?;
        for _ in 0..pictures {
            self.add_slot()?;
        }
        Ok(())
    }

    fn add_slot(&mut self) -> Result<()> {
        let mut input = NV_ENC_CREATE_INPUT_BUFFER::zeroed();
        input.version = version::INPUT_BUFFER;
        (input.width, input.height) = self.size;
        input.bufferFmt = buffer_format(self.format);
        // SAFETY: the encoder is initialised; the buffer is destroyed with the session.
        let status = unsafe { (self.table.create_input)(self.handle, &raw mut input) };
        self.check(status, "nvEncCreateInputBuffer")?;
        self.slots.push(Slot {
            input: input.inputBuffer,
            output: ptr::null_mut(),
        });
        let mut output = NV_ENC_CREATE_BITSTREAM_BUFFER::zeroed();
        output.version = version::BITSTREAM_BUFFER;
        // SAFETY: as above.
        let status = unsafe { (self.table.create_output)(self.handle, &raw mut output) };
        self.check(status, "nvEncCreateBitstreamBuffer")?;
        if let Some(slot) = self.slots.last_mut() {
            slot.output = output.bitstreamBuffer;
        }
        Ok(())
    }

    /// The headers of the stream, between start codes or as units of AV1.
    pub(super) fn headers(&self) -> Result<Vec<u8>> {
        let mut headers = vec![0_u8; LONGEST_HEADERS];
        let mut written = 0_u32;
        let mut payload = NV_ENC_SEQUENCE_PARAM_PAYLOAD::zeroed();
        payload.version = version::SEQUENCE;
        payload.inBufferSize = LONGEST_HEADERS as u32;
        payload.spsppsBuffer = headers.as_mut_ptr().cast();
        payload.outSPSPPSPayloadSize = (&raw mut written).cast();
        // SAFETY: both places live until the call is over, and the size of the first one is told.
        let status = unsafe { (self.table.headers)(self.handle, &raw mut payload) };
        self.check(status, "nvEncGetSequenceParams")?;
        headers.truncate(written as usize);
        Ok(headers)
    }

    /// Changes the settings for the pictures to come.
    pub(super) fn change(&mut self, parameters: &mut Parameters) -> Result<()> {
        let mut change = NV_ENC_RECONFIGURE_PARAMS::zeroed();
        change.version = version::RECONFIGURE;
        change.reInitEncodeParams = parameters.initialize;
        change.reInitEncodeParams.encodeConfig = (&raw mut parameters.config).cast();
        // SAFETY: the driver copies what the structure points to.
        let status = unsafe { (self.table.reconfigure)(self.handle, &raw mut change) };
        self.check(status, "nvEncReconfigureEncoder")
    }

    fn slot(&self, slot: usize) -> Result<&Slot> {
        let slot = self.slots.get(slot).ok_or_else(missing)?;
        if slot.input.is_null() || slot.output.is_null() {
            return Err(missing());
        }
        Ok(slot)
    }

    /// Lets `fill` write a picture into the input of a slot, whose last picture was read.
    pub(super) fn fill(&mut self, slot: usize, fill: impl FnOnce(&mut TargetPicture<'_>) -> Result<()>) -> Result<()> {
        let input = self.slot(slot)?.input;
        let mut lock = NV_ENC_LOCK_INPUT_BUFFER::zeroed();
        lock.version = version::LOCK_INPUT;
        lock.inputBuffer = input;
        // SAFETY: the buffer belongs to the session.
        let status = unsafe { (self.table.lock_input)(self.handle, &raw mut lock) };
        self.check(status, "nvEncLockInputBuffer")?;
        let pitch = lock.pitch as usize;
        let rows = self.size.1 as usize;
        let filled = if lock.bufferDataPtr.is_null() {
            Err(missing())
        } else {
            // SAFETY: a buffer of 4:2:0 has so many rows of the pitch, luma first, and is ours until it is unlocked.
            let bytes =
                unsafe { slice::from_raw_parts_mut(lock.bufferDataPtr.cast::<u8>(), pitch * (rows + rows / 2)) };
            fill(&mut TargetPicture {
                bytes,
                format: self.format,
                size: self.size,
                luma: PlanePlace { offset: 0, pitch },
                chroma: PlanePlace {
                    offset: pitch * rows,
                    pitch,
                },
            })
        };
        // SAFETY: it was locked above, and `bytes` is gone.
        let status = unsafe { (self.table.unlock_input)(self.handle, input) };
        filled.and(self.check(status, "nvEncUnlockInputBuffer"))
    }

    /// Starts to encode what [`fill`](Self::fill) wrote.
    pub(super) fn encode(&mut self, slot: usize, number: u64, is_key: bool) -> Result<()> {
        let &Slot { input, output } = self.slot(slot)?;
        let mut picture = NV_ENC_PIC_PARAMS::zeroed();
        picture.version = version::PICTURE;
        (picture.inputWidth, picture.inputHeight) = self.size;
        picture.inputPitch = self.size.0;
        picture.encodePicFlags = if is_key { NV_ENC_PIC_FLAG_FORCEIDR } else { 0 };
        picture.frameIdx = number as u32;
        picture.inputTimeStamp = number;
        picture.inputDuration = 1;
        picture.inputBuffer = input;
        picture.outputBitstream = output;
        picture.bufferFmt = buffer_format(self.format);
        picture.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
        self.has_encoded = true;
        // SAFETY: both buffers belong to the session and are not touched until the output was read.
        let status = unsafe { (self.table.encode)(self.handle, &raw mut picture) };
        // without reordering the driver never has to wait for more pictures, so that is a failure too
        self.check(status, "nvEncEncodePicture")
    }

    /// Waits for the picture of a slot and returns what the driver wrote.
    pub(super) fn read(&mut self, slot: usize) -> Result<Vec<u8>> {
        let output = self.slot(slot)?.output;
        let mut lock = NV_ENC_LOCK_BITSTREAM::zeroed();
        lock.version = version::LOCK_BITSTREAM;
        lock.outputBitstream = output;
        // SAFETY: the buffer belongs to the session, and a picture was sent to it.
        let status = unsafe { (self.table.lock_output)(self.handle, &raw mut lock) };
        self.check(status, "nvEncLockBitstream")?;
        let bytes = if lock.bitstreamBufferPtr.is_null() {
            Err(missing())
        } else {
            let size = lock.bitstreamSizeInBytes as usize;
            // SAFETY: the driver wrote so many bytes, which stay until the buffer is unlocked.
            Ok(unsafe { slice::from_raw_parts(lock.bitstreamBufferPtr.cast::<u8>(), size) }.to_vec())
        };
        // SAFETY: it was locked above, and the bytes were copied.
        let status = unsafe { (self.table.unlock_output)(self.handle, output) };
        self.check(status, "nvEncUnlockBitstream")?;
        self.check(lock.hwEncodeStatus, "encoding")?;
        bytes
    }

    /// Tells the driver that no picture follows, for which it finishes the last ones.
    fn finish(&self) {
        let mut end = NV_ENC_PIC_PARAMS::zeroed();
        end.version = version::PICTURE;
        end.encodePicFlags = NV_ENC_PIC_FLAG_EOS;
        // SAFETY: such a picture has no buffers. Nobody is left to hear of a failure.
        unsafe { (self.table.encode)(self.handle, &raw mut end) };
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.handle.is_null() {
            return;
        }
        if self.has_encoded {
            self.finish();
        }
        for slot in &self.slots {
            // SAFETY: the buffers belong to the session, and it does not work with them any more.
            unsafe {
                (self.table.destroy_input)(self.handle, slot.input);
                if !slot.output.is_null() {
                    (self.table.destroy_output)(self.handle, slot.output);
                }
            }
        }
        // SAFETY: nobody uses the session after this.
        unsafe { (self.table.close)(self.handle) };
    }
}
