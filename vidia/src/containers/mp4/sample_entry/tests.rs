use super::{super::boxes::HEADER, *};

fn boxed(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (HEADER + payload.len()) as u32;
    [size.to_be_bytes().as_slice(), &kind, payload].concat()
}

fn entry(kind: FourCc, payload: &[u8]) -> Mp4Box<'_> {
    Mp4Box {
        kind,
        offset: 0,
        payload_offset: HEADER as u64,
        payload,
        overruns: false,
    }
}

#[test]
fn encrypted_video_tells_its_codec() {
    let mut payload = vec![0; ENTRY_HEADER + VISUAL_BEFORE_SIZE];
    payload.extend([2, 128, 1, 104]);
    payload.resize(payload.len() + VISUAL_AFTER_SIZE, 0);
    let without_protection = SampleEntry::parse_video(&entry(ENCRYPTED_VIDEO, &payload)).unwrap();
    payload.extend(boxed(*b"avcC", &[1, 100]));
    payload.extend(boxed(PROTECTION, &boxed(ORIGINAL_FORMAT, b"avc1")));
    let encrypted = SampleEntry::parse_video(&entry(ENCRYPTED_VIDEO, &payload)).unwrap();
    let codec = |entry: &SampleEntry| match &entry.kind {
        TrackKind::Video(video) => (video.codec, video.width, video.height),
        _ => panic!("no video"),
    };
    assert_eq!(codec(&encrypted), (VideoCodec::Encrypted(*b"avc1"), 640, 360));
    assert_eq!(encrypted.codec_config, [1, 100]);
    assert_eq!(codec(&without_protection).0, VideoCodec::Encrypted(ENCRYPTED_VIDEO));
}

#[test]
fn encrypted_sound_has_the_frames_of_its_codec() {
    const BEFORE_BOXES: usize = 20;
    let mut payload = vec![0; ENTRY_HEADER + BEFORE_BOXES];
    assert!(
        !SampleEntry::parse_sound(&entry(ENCRYPTED_SOUND, &payload))
            .unwrap()
            .has_frames
    );
    payload.extend(boxed(PROTECTION, &boxed(ORIGINAL_FORMAT, b"mp4a")));
    assert!(
        SampleEntry::parse_sound(&entry(ENCRYPTED_SOUND, &payload))
            .unwrap()
            .has_frames
    );
}
