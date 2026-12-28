//! An encoder of a driver at work. It is asynchronous: events tell when it takes a picture and when one is ready.

use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    slice,
    time::{Duration, Instant},
};

use windows::{
    Win32::Media::MediaFoundation::{
        CODECAPI_AVEncVideoForceKeyFrame, ICodecAPI, IMFActivate, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType,
        IMFSample, IMFShutdown, IMFTransform, METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
        MF_E_NO_EVENTS_AVAILABLE, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        MF_EVENT_FLAG_NO_WAIT, MF_LOW_LATENCY, MF_MT_MPEG_SEQUENCE_HEADER, MF_TRANSFORM_ASYNC,
        MF_TRANSFORM_ASYNC_UNLOCK, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_TYPE, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_INFO, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    },
    core::Interface,
};

use super::{
    library::functions,
    settings::{describe_input, describe_output, number, set_encoder, set_quantiser, stride_of},
};
use crate::{
    decoders::common::error::Result,
    encoders::common::{EncoderConfig, Look},
    hw::{
        com::{created, failed},
        decoder::refused,
        encoder::Planned,
        frames::{Format, PlanePlace},
        upload::{Samples, TargetPicture},
        written::Kind,
    },
};

/// An encoder without any event for so long is stuck.
const TIMEOUT: Duration = Duration::from_secs(10);
/// An encoder without any event for so long may wait for more pictures, although it was asked not to.
const PATIENCE: Duration = Duration::from_millis(200);
const PAUSE: Duration = Duration::from_micros(200);
/// Media Foundation counts time in 100 ns.
const TICKS_PER_SECOND: u64 = 10_000_000;

/// The encoder, shut down when it is dropped.
struct Active {
    activate: IMFActivate,
    transform: IMFTransform,
}

impl Active {
    fn new(activate: &IMFActivate) -> Result<Self> {
        // SAFETY: the object is valid.
        let transform = unsafe { activate.ActivateObject() }.map_err(failed("ActivateObject"))?;
        Ok(Self {
            activate: activate.clone(),
            transform,
        })
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        // SAFETY: both are valid, and nothing is asked of them afterwards. Nobody is left to hear of a failure.
        unsafe {
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}

pub(super) struct Stream {
    active: Active,
    events: IMFMediaEventGenerator,
    settings: ICodecAPI,
    output: MFT_OUTPUT_STREAM_INFO,
    kind: Kind,
    format: Format,
    size: (u32, u32),
    /// Ticks for each picture, by numerator and denominator.
    duration: (u64, u64),
    look: Look,
    quantiser: u8,
    /// Pictures that the encoder asked for and did not get yet.
    wanted: usize,
    /// For each picture inside, whether it has to be a key picture.
    inside: VecDeque<bool>,
    /// The beginning of a picture that comes in several pieces.
    partial: Vec<u8>,
    ready: VecDeque<Vec<u8>>,
    is_drained: bool,
    /// Parameter sets that the type of the output tells.
    headers: Vec<u8>,
}

fn new_type() -> Result<IMFMediaType> {
    let create = functions()?.create_media_type;
    // SAFETY: the function makes an object with this interface.
    unsafe { created("MFCreateMediaType", |place| create(place)) }
}

/// A sample with one buffer of at least so many bytes.
fn new_sample(length: u32) -> Result<(IMFSample, IMFMediaBuffer)> {
    let functions = functions()?;
    // SAFETY: the functions make objects with these interfaces, and both are valid afterwards.
    unsafe {
        let buffer: IMFMediaBuffer = created("MFCreateMemoryBuffer", |place| {
            (functions.create_memory_buffer)(length, place)
        })?;
        let sample: IMFSample = created("MFCreateSample", |place| (functions.create_sample)(place))?;
        sample.AddBuffer(&buffer).map_err(failed("AddBuffer"))?;
        Ok((sample, buffer))
    }
}

/// Lets `write` fill the first `length` bytes of a buffer.
fn fill(buffer: &IMFMediaBuffer, length: u32, write: impl FnOnce(&mut [u8]) -> Result<()>) -> Result<()> {
    let mut start = std::ptr::null_mut();
    let mut room = 0;
    // SAFETY: the buffer is valid, as are the places. It is unlocked below.
    unsafe { buffer.Lock(&raw mut start, Some(&raw mut room), None) }.map_err(failed("Lock"))?;
    let result = if start.is_null() || room < length {
        Err(refused("the buffer for a picture is too small"))
    } else {
        // SAFETY: the memory has `room` bytes until it is unlocked, and nobody else uses it.
        write(unsafe { slice::from_raw_parts_mut(start, length as usize) })
    };
    // SAFETY: it was locked above, and the slice is gone.
    unsafe { buffer.Unlock() }.map_err(failed("Unlock"))?;
    result?;
    // SAFETY: the buffer is valid and has so many bytes.
    unsafe { buffer.SetCurrentLength(length) }.map_err(failed("SetCurrentLength"))
}

fn bytes_of(sample: &IMFSample) -> Result<Vec<u8>> {
    // SAFETY: the sample is valid.
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(failed("ConvertToContiguousBuffer"))?;
    let mut start = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: the buffer is valid, as are the places. It is unlocked below.
    unsafe { buffer.Lock(&raw mut start, None, Some(&raw mut length)) }.map_err(failed("Lock"))?;
    let bytes = if start.is_null() {
        Vec::new()
    } else {
        // SAFETY: the memory has so many bytes until it is unlocked.
        unsafe { slice::from_raw_parts(start, length as usize) }.to_vec()
    };
    // SAFETY: it was locked above, and the slice is gone.
    unsafe { buffer.Unlock() }.map_err(failed("Unlock"))?;
    Ok(bytes)
}

/// Empty when the type has none.
fn headers_of(output: &IMFMediaType) -> Vec<u8> {
    // SAFETY: the type is valid, and the list has the size that it tells.
    let read = || unsafe {
        let size = output.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
        let mut headers = vec![0; size as usize];
        output.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut headers, None).ok()?;
        Some(headers)
    };
    read().unwrap_or_default()
}

impl Stream {
    pub(super) fn open(
        activate: &IMFActivate,
        kind: Kind,
        format: Format,
        config: &EncoderConfig,
        first: &Planned,
    ) -> Result<Self> {
        let active = Active::new(activate)?;
        let transform = &active.transform;
        // SAFETY: the encoder is valid, and the attributes are numbers.
        unsafe {
            let attributes = transform.GetAttributes().map_err(failed("GetAttributes"))?;
            if attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                attributes
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .map_err(failed("MF_TRANSFORM_ASYNC_UNLOCK"))?;
            }
            // one that does not know it keeps pictures longer, which `read` takes into account
            let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
        }
        let events: IMFMediaEventGenerator = transform.cast().map_err(failed("an encoder without events"))?;
        let settings: ICodecAPI = transform.cast().map_err(failed("ICodecAPI"))?;
        set_encoder(&settings, config, first.qp)?;
        let (output_type, input_type) = (new_type()?, new_type()?);
        describe_output(&output_type, kind, config, first.look)?;
        describe_input(&input_type, format, config, first.look)?;
        // SAFETY: everything is valid. An encoder wants the type of its output first, and streaming begins when it has both.
        let (output, headers) = unsafe {
            transform
                .SetOutputType(0, &output_type, 0)
                .map_err(failed("SetOutputType"))?;
            transform
                .SetInputType(0, &input_type, 0)
                .map_err(failed("SetInputType"))?;
            let output = transform
                .GetOutputStreamInfo(0)
                .map_err(failed("GetOutputStreamInfo"))?;
            let current = transform.GetOutputCurrentType(0).ok();
            (output, current.as_ref().map(headers_of).unwrap_or_default())
        };
        let frame = config.frame_duration;
        let stream = Self {
            active,
            events,
            settings,
            output,
            kind,
            format,
            size: (config.width, config.height),
            duration: (
                u64::from(frame.numerator) * TICKS_PER_SECOND,
                u64::from(frame.denominator.max(1)),
            ),
            look: first.look,
            quantiser: first.qp,
            wanted: 0,
            inside: VecDeque::new(),
            partial: Vec::new(),
            ready: VecDeque::new(),
            is_drained: false,
            headers,
        };
        stream.tell(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, "BEGIN_STREAMING")?;
        stream.tell(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "START_OF_STREAM")?;
        Ok(stream)
    }

    pub(super) const fn look(&self) -> Look {
        self.look
    }

    pub(super) fn announced_headers(&self) -> &[u8] {
        &self.headers
    }

    fn tell(&self, message: MFT_MESSAGE_TYPE, name: &str) -> Result<()> {
        // SAFETY: the encoder is valid, and none of the messages in use has a parameter.
        unsafe { self.active.transform.ProcessMessage(message, 0) }.map_err(failed(name))
    }

    /// Time of the start of a picture.
    fn time(&self, number: u64) -> i64 {
        let (ticks, denominator) = self.duration;
        let time = u128::from(number) * u128::from(ticks) / u128::from(denominator);
        i64::try_from(time).unwrap_or(i64::MAX)
    }

    fn sample_of(&self, samples: Samples<'_>, number: u64) -> Result<IMFSample> {
        let (_, height) = self.size;
        let stride = stride_of(self.format, self.size.0);
        let length = u64::from(stride) * u64::from(height) * 3 / 2;
        let length = u32::try_from(length).map_err(|_| refused("a picture of more than 4 GiB"))?;
        let (sample, buffer) = new_sample(length)?;
        let pitch = stride as usize;
        fill(&buffer, length, |bytes| {
            TargetPicture {
                bytes,
                format: self.format,
                size: self.size,
                luma: PlanePlace { offset: 0, pitch },
                chroma: PlanePlace {
                    offset: pitch * height as usize,
                    pitch,
                },
            }
            .fill(samples)
        })?;
        let time = self.time(number);
        let duration = self.time(number.saturating_add(1)).saturating_sub(time);
        // SAFETY: the sample is valid.
        unsafe {
            sample
                .SetSampleTime(time)
                .and_then(|()| sample.SetSampleDuration(duration))
        }
        .map_err(failed("the time of a picture"))?;
        Ok(sample)
    }

    pub(super) fn encode(&mut self, samples: Samples<'_>, picture: &Planned) -> Result<()> {
        let sample = self.sample_of(samples, picture.number)?;
        loop {
            if !self.follow_until(TIMEOUT, |stream| stream.wanted > 0)? {
                return Err(refused("the encoder takes no more pictures"));
            }
            self.wanted -= 1;
            if self.quantiser != picture.qp {
                set_quantiser(&self.settings, picture.qp)?;
                self.quantiser = picture.qp;
            }
            if picture.is_key() && picture.number > 0 {
                // SAFETY: the interface is valid, and the property is a number of 32 bits.
                unsafe { self.settings.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &number(1)) }
                    .map_err(failed("CODECAPI_AVEncVideoForceKeyFrame"))?;
            }
            // SAFETY: encoder and sample are valid, and the encoder asked for a picture.
            match unsafe { self.active.transform.ProcessInput(0, &sample, 0) } {
                Ok(()) => break,
                // it asked for one before something that made it change its mind, and will ask again
                Err(error) if error.code() == MF_E_NOTACCEPTING => {}
                Err(error) => return Err(failed("ProcessInput")(error)),
            }
        }
        self.inside.push_back(picture.is_key());
        while self.follow()? {}
        Ok(())
    }

    /// The oldest picture that was not read, with whatever headers the driver put in front of it.
    pub(super) fn read(&mut self) -> Result<Vec<u8>> {
        if !self.follow_until(PATIENCE, |stream| !stream.ready.is_empty())? {
            self.drain()?;
        }
        self.ready
            .pop_front()
            .ok_or_else(|| refused("the encoder keeps a picture"))
    }

    /// Makes the encoder give out all that it has.
    fn drain(&mut self) -> Result<()> {
        self.is_drained = false;
        // what it asked for before does not count any more
        self.wanted = 0;
        self.tell(MFT_MESSAGE_COMMAND_DRAIN, "DRAIN")?;
        if !self.follow_until(TIMEOUT, |stream| stream.is_drained)? {
            return Err(refused("the encoder is stuck"));
        }
        // it asks for pictures again only after this
        self.tell(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "START_OF_STREAM")
    }

    /// Handles events until `is_done`; `false` when there was none for a time.
    fn follow_until(&mut self, patience: Duration, is_done: impl Fn(&Self) -> bool) -> Result<bool> {
        let mut last = Instant::now();
        while !is_done(self) {
            if self.follow()? {
                last = Instant::now();
            } else if last.elapsed() > patience {
                return Ok(false);
            } else {
                std::thread::sleep(PAUSE);
            }
        }
        Ok(true)
    }

    /// Handles the next event, if there is one.
    fn follow(&mut self) -> Result<bool> {
        // SAFETY: the interface is valid, and the call does not wait.
        let event = match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
            Ok(event) => event,
            Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(false),
            Err(error) => return Err(failed("GetEvent")(error)),
        };
        // SAFETY: the event is valid.
        let (kind, status) = unsafe { (event.GetType(), event.GetStatus()) };
        let kind = kind.map_err(failed("GetType"))?;
        status
            .and_then(windows::core::HRESULT::ok)
            .map_err(failed("an event of the encoder"))?;
        let is = |known: windows::Win32::Media::MediaFoundation::MF_EVENT_TYPE| kind == known.0.cast_unsigned();
        if is(METransformNeedInput) {
            self.wanted += 1;
        } else if is(METransformHaveOutput) {
            self.take_output()?;
        } else if is(METransformDrainComplete) {
            self.is_drained = true;
        }
        Ok(true)
    }

    fn take_output(&mut self) -> Result<()> {
        const SMALLEST_BUFFER: u32 = 1 << 20;
        let brings_samples =
            (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0).cast_unsigned();
        let sample = if self.output.dwFlags & brings_samples == 0 {
            let (width, height) = self.size;
            let largest = u64::from(width) * u64::from(height) * 3;
            let length = u32::try_from(largest).unwrap_or(u32::MAX);
            Some(new_sample(length.max(self.output.cbSize).max(SMALLEST_BUFFER))?.0)
        } else {
            None
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0;
        // SAFETY: the encoder is valid and said that it has something in its only stream.
        let result = unsafe { self.active.transform.ProcessOutput(0, &mut buffers, &raw mut status) };
        let [buffer] = buffers;
        let sample = ManuallyDrop::into_inner(buffer.pSample);
        drop(ManuallyDrop::into_inner(buffer.pEvents));
        match result {
            Ok(()) => {}
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => return self.take_new_type(),
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
            Err(error) => return Err(failed("ProcessOutput")(error)),
        }
        let sample = sample.ok_or_else(|| refused("ProcessOutput gave no sample"))?;
        self.partial.extend(bytes_of(&sample)?);
        // headers may come by themselves in front of the picture
        if self.kind.packet(&self.partial).is_err() {
            return Ok(());
        }
        let picture = std::mem::take(&mut self.partial);
        let has_to_be_key = self
            .inside
            .pop_front()
            .ok_or_else(|| refused("the encoder gave more pictures than it got"))?;
        if has_to_be_key && !self.kind.is_key(&picture) {
            return Err(refused("the encoder made no key picture where one was wanted"));
        }
        self.ready.push_back(picture);
        Ok(())
    }

    /// The encoder describes its output in another way than it was asked to, which it does before the first picture.
    fn take_new_type(&mut self) -> Result<()> {
        let transform = &self.active.transform;
        // SAFETY: the encoder is valid, and the type is its own.
        unsafe {
            let proposed = transform
                .GetOutputAvailableType(0, 0)
                .map_err(failed("GetOutputAvailableType"))?;
            transform
                .SetOutputType(0, &proposed, 0)
                .map_err(failed("SetOutputType"))?;
            self.output = transform
                .GetOutputStreamInfo(0)
                .map_err(failed("GetOutputStreamInfo"))?;
            self.headers = headers_of(&proposed);
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let messages = [
            MFT_MESSAGE_NOTIFY_END_OF_STREAM,
            MFT_MESSAGE_NOTIFY_END_STREAMING,
            MFT_MESSAGE_COMMAND_FLUSH,
        ];
        for message in messages {
            // nobody is left to hear of a failure
            let _ = self.tell(message, "the end");
        }
    }
}
