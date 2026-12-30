use super::{super::aac_tables::BANDS, *};

/// Low complexity, 44100 Hz, two channels.
const CONFIG: [u8; 2] = [0x12, 0x10];

/// A channel without any band.
const SILENCE: [u8; 4] = [0b0000_0000, 0b0000_0000, 0, 0b0000_0111];

#[test]
fn configurations() {
    let config = Config::parse(&CONFIG).unwrap();
    assert_eq!((config.profile, config.bands.0.len()), (Profile::LowComplexity, 50));
    // HE-AAC, 22050 Hz with 44100 Hz after band replication
    let replicated = Config::parse(&[0x2B, 0x92, 0x08, 0]).unwrap();
    assert_eq!(
        (replicated.profile, replicated.bands.0.len()),
        (Profile::LowComplexity, 48)
    );
    // enhanced low delay
    assert_eq!(Config::parse(&[0xF8, 0xE8, 0x50, 0]), None);
    assert_eq!(Config::parse(&[]), None);
}

#[test]
fn packets_end_with_their_last_element() {
    let config = Config::parse(&CONFIG).unwrap();
    // one channel: 7 bits of element, 8 of gain, 11 of layout, 3 flags, 3 for the end
    let packet = SILENCE;
    assert_eq!(check(&config, &packet), Ok(()));
    assert_eq!(check(&config, &[&packet[..], &[0, 0]].concat()), Ok(()));
    assert!(check(&config, &[&packet[..], &[1]].concat()).is_err());
    // an empty fill element before, and a set bit up to the next byte
    let padded = [0b1100_0000, 0, 0, 0, 0b0000_1111];
    assert_eq!(check(&config, &padded), Ok(()));
    assert!(check(&config, &[&padded[..], &[1]].concat()).is_err());
    assert_eq!(check(&config, &packet[..3]), Err(CUT));
    assert_eq!(check(&config, &[]), Err(CUT));
}

#[test]
fn noise_ends_without_a_panic() {
    let mut state = 1_u32;
    let mut accepted = 0;
    for size in 0..2000 {
        let noise: Vec<u8> = (0..size % 700)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let profiles = [Profile::Main, Profile::LowComplexity, Profile::LongTermPrediction];
        for profile in profiles {
            let config = Config {
                profile,
                bands: BANDS[size % BANDS.len()],
            };
            accepted += u32::from(check(&config, &noise).is_ok());
        }
    }
    assert!(accepted < 100, "{accepted}");
}
