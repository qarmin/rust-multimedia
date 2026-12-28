//! Re-encodes the first frames of a video as H.264 in MP4: `cargo run --release --example encode -- in.mp4 out.mp4`.
use std::{env, error::Error, fs::File, io::BufWriter, path::Path};

use vidia::{
    Cancel, ContainerFormat, Limits, MappedFile, VideoReader,
    encode::{
        self, EncoderConfig, FrameDuration,
        mux::{Muxer, VideoStream},
    },
    media::VideoCodec,
};

const FRAMES: usize = 100;
const FRAME_RATE: u32 = 25;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let (Some(input), Some(output)) = (args.next(), args.next()) else {
        return Err("usage: encode <input video> <output.mp4>".into());
    };
    let file = MappedFile::open(Path::new(&input))?;
    let mut reader = VideoReader::open(&file, Limits::default(), &Cancel::default())?;
    let mut encoder = None;
    let mut muxer = None;
    for _ in 0..FRAMES {
        let Some((_, frame)) = reader.next_frame()? else { break };
        let frame = encode::crop_to_even(&encode::to_yuv420(&frame, 8));
        let encoder = match &mut encoder {
            Some(encoder) => encoder,
            slot => slot.insert(encode::open(
                VideoCodec::H264,
                EncoderConfig::new(frame.width, frame.height, FRAME_RATE),
            )?),
        };
        encoder.send(&frame)?;
        let muxer = match &mut muxer {
            Some(muxer) => muxer,
            slot => slot.insert(Muxer::new(
                ContainerFormat::Mp4,
                BufWriter::new(File::create(&output)?),
                &VideoStream {
                    codec: VideoCodec::H264,
                    width: frame.width,
                    height: frame.height,
                    frame_duration: FrameDuration::new(1, FRAME_RATE),
                    codec_config: encoder.codec_config(),
                },
            )?),
        };
        while let Some(packet) = encoder.receive() {
            muxer.write(&packet)?;
        }
    }
    let (Some(mut encoder), Some(mut muxer)) = (encoder, muxer) else {
        return Err("no pictures".into());
    };
    encoder.flush()?;
    while let Some(packet) = encoder.receive() {
        muxer.write(&packet)?;
    }
    muxer.finish()?;
    Ok(())
}
