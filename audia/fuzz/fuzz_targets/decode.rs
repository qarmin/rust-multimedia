//! Hands packets of any content to a decoder, see `audia_fuzz::decoder_input` for the form of the input.
#![no_main]

use std::borrow::Cow;

use audia::{
    codecs,
    media::{Packet, Trim},
    samples::AudioBuffer,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Some((track, packets)) = audia_fuzz::track_and_packets(input) else {
        return;
    };
    let open = || codecs::open(&track, &audia_fuzz::control());
    let (Ok(mut decoder), Ok(mut verifier)) = (open(), open()) else {
        return;
    };
    let (mut samples, mut unheard) = (AudioBuffer::default(), AudioBuffer::default());
    let mut floats: Vec<f32> = Vec::new();
    for (index, data) in packets.iter().enumerate() {
        let packet = Packet {
            track: track.id,
            offset: 0,
            time: Some(index as i64),
            duration: None,
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(data),
        };
        let decoded = decoder.decode(&packet, &mut samples);
        let verified = verifier.verify(&packet, &mut unheard);
        assert_eq!(
            verified.map_err(|error| error.to_string()),
            decoded.as_ref().map(|_| ()).map_err(ToString::to_string)
        );
        if decoded.is_err() {
            continue;
        }
        assert_eq!((unheard.len(), unheard.spec()), (samples.len(), samples.spec()));
        let spec = samples.spec();
        assert_eq!(samples.channels().count(), usize::from(spec.channels.count()));
        floats.clear();
        samples.interleave(&mut floats);
        assert_eq!(floats.len(), samples.len() * usize::from(spec.channels.count()));
    }
});
