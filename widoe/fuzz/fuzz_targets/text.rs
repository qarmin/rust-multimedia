//! Subtitles and captions of any file are read without a panic, and a file of SubRip says the same after it was written again.
#![no_main]

use libfuzzer_sys::fuzz_target;
use widoe::{
    captions::{CaptionChannel, CaptionOptions, captions},
    edit::{SubtitleOptions, from_srt, subtitles, to_srt},
};

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let found = from_srt(text);
        assert_eq!(from_srt(&to_srt(&found)), found);
    }
    for channel in [CaptionChannel::First, CaptionChannel::Third] {
        let options = CaptionOptions {
            channel,
            ..CaptionOptions::default()
        };
        if let Ok(found) = captions(data, &options) {
            assert!(
                found
                    .iter()
                    .all(|caption| caption.start < caption.end && !caption.text.is_empty())
            );
        }
    }
    if let Ok(found) = subtitles(data, &SubtitleOptions::default()) {
        assert!(found.iter().all(|subtitle| subtitle.start < subtitle.end));
    }
});
