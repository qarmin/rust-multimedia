//! What x265 writes about its settings into the first picture, as far as they change samples.

use memchr::memmem;

use super::settings::Samples;

const SIGNATURE: &[u8] = b"x265 (build";
const OPTIONS_MARKER: &[u8] = b"options: ";
/// Longer than any message of the encoder.
const MAX_MESSAGE: usize = 1 << 14;
const FILTER_LIMIT: i32 = 6;
const CHROMA_LIMIT: i32 = 12;

/// The settings of samples in the first message in the data. The matrices are not in it.
pub(super) fn samples(data: &[u8], usual: Samples) -> Option<Samples> {
    memmem::find_iter(data, SIGNATURE).find_map(|start| {
        let message = data.get(start..)?;
        let message = message.get(..MAX_MESSAGE).unwrap_or(message);
        let options = message.get(memmem::find(message, OPTIONS_MARKER)? + OPTIONS_MARKER.len()..)?;
        // it ends with the unit, whose last byte is no text
        let length = options.iter().position(|byte| !matches!(byte, b' '..=b'~'))?;
        parse(str::from_utf8(options.get(..length)?).ok()?, usual)
    })
}

fn parse(options: &str, usual: Samples) -> Option<Samples> {
    let mut samples = usual;
    let mut known = 0;
    for option in options.split_ascii_whitespace() {
        let (key, value) = option.split_once('=').unwrap_or((option, ""));
        known += 1;
        match key {
            "strong-intra-smoothing" => samples.smooths_strongly = true,
            "no-strong-intra-smoothing" => samples.smooths_strongly = false,
            "constrained-intra" => samples.constrains_intra = true,
            "no-constrained-intra" => samples.constrains_intra = false,
            "no-deblock" => samples.leaves_edges = true,
            "deblock" => {
                // old versions only say that there is a filter
                if let Some((tc, beta)) = value.split_once(':') {
                    samples.filter_offsets = [offset(beta, FILTER_LIMIT)?, offset(tc, FILTER_LIMIT)?];
                }
            }
            "cbqpoffs" => samples.chroma_offsets[0] = offset(value, CHROMA_LIMIT)?,
            "crqpoffs" => samples.chroma_offsets[1] = offset(value, CHROMA_LIMIT)?,
            _ => known -= 1,
        }
    }
    (known > 0).then_some(samples)
}

fn offset(value: &str, limit: i32) -> Option<i32> {
    value.parse().ok().filter(|offset| (-limit..=limit).contains(offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_of_x265_are_understood() {
        let message = b"\x00x265 (build 215) - 4.1 - options: cpuid=1 no-wpp constrained-intra no-strong-intra-smoothing deblock=4:-1 \
            sao cbqpoffs=-3 crqpoffs=2 rc=crf\x80\x00";
        let expected = Samples {
            constrains_intra: true,
            smooths_strongly: false,
            filter_offsets: [-1, 4],
            chroma_offsets: [-3, 2],
            ..Samples::USUAL
        };
        assert_eq!(samples(message, Samples::USUAL), Some(expected));
        let old = b"x265 (build 79) - options: deblock cbqpoffs=0\x80";
        assert_eq!(samples(old, Samples::USUAL), Some(Samples::USUAL));
        let without = b"x265 (build 215) - options: no-deblock\x80";
        assert!(samples(without, Samples::USUAL).unwrap().leaves_edges);
    }

    #[test]
    fn damaged_messages_are_not_believed() {
        for message in [
            &b"x265 (build 215) - options: cbqpoffs=99\x80"[..],
            b"x265 (build 215) - options: \x80",
            b"x265 (build 215)",
            b"x265 (build 215) - options: cbqpoffs=1",
        ] {
            assert_eq!(samples(message, Samples::USUAL), None);
        }
    }
}
