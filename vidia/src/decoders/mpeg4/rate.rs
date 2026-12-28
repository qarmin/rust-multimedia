//! How many pictures a second a stream has, from the times in its headers.

use super::{
    Clock, FIRST_LAYER, GROUP, LAST_LAYER, PICTURE, VISUAL_OBJECT,
    header::{Layer, Vop, VopKind},
};
use crate::decoders::common::blocks::{bits::BitReader, sections};

/// Pictures in a time and that time in seconds, from the beginning of a stream with start codes. `None` when too few pictures are
/// there and the layer does not say that they are evenly spaced.
pub fn frame_rate(data: &[u8]) -> Option<(u32, u32)> {
    const MOST_PICTURES: usize = 100;
    let mut version = 1;
    let mut layer: Option<Layer> = None;
    let mut clock = Clock::default();
    let mut times = Vec::new();
    for (_, code, body) in sections(data) {
        let mut bits = BitReader::new(body);
        match code {
            VISUAL_OBJECT if bits.flag() => version = bits.read(4),
            FIRST_LAYER..=LAST_LAYER => {
                let Ok(new) = Layer::parse(&mut bits, version) else {
                    continue;
                };
                let has_other_times = |old: &Layer| old.time_resolution != new.time_resolution;
                if layer.as_ref().is_some_and(has_other_times) {
                    times.clear();
                    clock = Clock::default();
                }
                layer = Some(new);
            }
            GROUP => clock.read_group(&mut bits),
            PICTURE => {
                if let Some(layer) = &layer
                    && let Ok(vop) = Vop::parse(&mut bits, layer)
                {
                    times.extend(clock.time_shown(&vop, layer.time_resolution.into()));
                }
            }
            _ => {}
        }
        if times.len() == MOST_PICTURES {
            break;
        }
    }
    let layer = layer?;
    // pictures shown before the last one that others refer to may be missing
    times.retain(|&time| time <= clock.references[0]);
    let told = layer.fixed_increment.map(|ticks| (layer.time_resolution, ticks));
    of_times(times, layer.time_resolution).or(told)
}

impl Clock {
    /// When a picture is shown, `None` for one without content that stands for another one.
    fn time_shown(&mut self, vop: &Vop, resolution: i64) -> Option<i64> {
        if vop.kind == VopKind::Bidirectional {
            return Some((self.seconds[0] + i64::from(vop.seconds)) * resolution + i64::from(vop.ticks));
        }
        let time = (self.seconds[1] + i64::from(vop.seconds)) * resolution + i64::from(vop.ticks);
        if !vop.is_coded && time <= self.references[1] {
            return None;
        }
        self.add_reference(vop, resolution);
        Some(time)
    }
}

/// The mean rate of pictures shown at these times, unless a jump lies between them.
fn of_times(mut times: Vec<i64>, resolution: u32) -> Option<(u32, u32)> {
    const LEAST_GAPS: usize = 4;
    /// The longest gap in shortest ones where encoders only leave pictures out.
    const MOST_UNEVEN: i64 = 4;
    times.sort_unstable();
    times.dedup();
    let gaps = || times.array_windows().map(|[before, after]| after - before);
    let (shortest, longest) = (gaps().min()?, gaps().max()?);
    let count = times.len() - 1;
    if count < LEAST_GAPS || longest > shortest.saturating_mul(MOST_UNEVEN) {
        return None;
    }
    if shortest == longest {
        return Some((resolution, u32::try_from(shortest).ok()?));
    }
    let span = u32::try_from(times.last()? - times.first()?).ok()?;
    Some((resolution.checked_mul(count as u32)?, span))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(code: u8, bits: &str) -> Vec<u8> {
        let bits: Vec<u32> = bits.chars().filter_map(|bit| bit.to_digit(2)).collect();
        let byte = |bits: &[u32]| {
            let places = bits.iter().enumerate();
            places.fold(0, |byte, (at, &bit)| byte | (bit << (7 - at)) as u8)
        };
        [0, 0, 1, code].into_iter().chain(bits.chunks(8).map(byte)).collect()
    }

    /// 16x16 with 25 ticks in a second.
    fn layer(fixed: &str) -> Vec<u8> {
        let settings = "0 00000001 0 0001 0 00 1 0000000000011001 1";
        unit(
            FIRST_LAYER,
            &format!("{settings} {fixed} 1 0000000010000 1 0000000010000 1 0 1 0 0 0 1 1 0 0"),
        )
    }

    fn picture(kind: char, time: u32) -> Vec<u8> {
        let seconds = "1".repeat(time as usize / 25);
        let ticks = time % 25;
        // quantiser and ranges of vectors
        let (kind, rest) = match kind {
            'I' => ("00", "1 000 00001"),
            'P' => ("01", "1 0 000 00001 001"),
            'B' => ("10", "1 000 00001 001 001"),
            _ => ("01", "0"),
        };
        unit(PICTURE, &format!("{kind} {seconds}0 1 {ticks:05b} 1 {rest}"))
    }

    fn stream(fixed: &str, pictures: &[(char, u32)]) -> Vec<u8> {
        let pictures = pictures.iter().map(|&(kind, time)| picture(kind, time));
        [layer(fixed)].into_iter().chain(pictures).flatten().collect()
    }

    #[test]
    fn times_tell_the_rate() {
        let with_two = [
            ('I', 0),
            ('P', 6),
            ('B', 2),
            ('B', 4),
            ('-', 6),
            ('P', 12),
            ('B', 8),
            ('B', 10),
            ('P', 18),
        ];
        assert_eq!(frame_rate(&stream("0", &with_two)), Some((25, 2)));
        assert_eq!(frame_rate(&stream("0", &with_two[..5])), None);
        // a fixed distance of 5 ticks
        assert_eq!(frame_rate(&stream("1 00101", &with_two[..5])), Some((25, 5)));
        assert_eq!(frame_rate(&layer("1 00000")), None);
        // the second of each time counts from the picture before
        let longer = [
            ('I', 0),
            ('P', 10),
            ('P', 20),
            ('P', 30),
            ('P', 15),
            ('P', 25),
            ('P', 10),
        ];
        assert_eq!(frame_rate(&stream("0", &longer)), Some((25, 10)));
    }

    #[test]
    fn uneven_times_have_a_mean() {
        assert_eq!(of_times(vec![0, 100, 67, 33, 133], 1000), Some((4000, 133)));
        assert_eq!(of_times(vec![0, 40, 80, 120, 4000], 1000), None);
        assert_eq!(of_times(vec![0, 40, 80], 1000), None);
        assert_eq!(of_times(Vec::new(), 1000), None);
    }
}
