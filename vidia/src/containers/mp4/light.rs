//! The boxes about the light of a film of high dynamic range: those of ISO/IEC 14496-12, and those that the binding of VP9
//! has of its own.

use super::boxes::{FourCc, Mp4Box};
use crate::media::{ContentLight, HdrInfo, MasteringScreen};

pub(super) const SCREEN: FourCc = *b"mdcv";
pub(super) const CONTENT: FourCc = *b"clli";
pub(super) const SCREEN_VP9: FourCc = *b"SmDm";
pub(super) const CONTENT_VP9: FourCc = *b"CoLL";
/// Version and flags in front of the content of the last two.
const FULL_BOX: usize = 4;

/// Takes over what a box in the description of a video tells.
pub(super) fn read(child: &Mp4Box<'_>, hdr: &mut HdrInfo) {
    let behind_version = || child.payload.get(FULL_BOX..).unwrap_or_default();
    let new = match child.kind {
        SCREEN => HdrInfo {
            screen: MasteringScreen::from_bytes(child.payload),
            content: None,
        },
        SCREEN_VP9 => HdrInfo {
            screen: MasteringScreen::from_fixed_point(behind_version()),
            content: None,
        },
        CONTENT => HdrInfo {
            screen: None,
            content: ContentLight::from_bytes(child.payload),
        },
        CONTENT_VP9 => HdrInfo {
            screen: None,
            content: ContentLight::from_bytes(behind_version()),
        },
        _ => return,
    };
    *hdr = new.or(*hdr);
}

/// Appends the boxes for a description of this kind.
#[cfg(feature = "rewrite")]
pub(super) fn write(out: &mut Vec<u8>, hdr: HdrInfo, entry: Option<&FourCc>) {
    use super::assembly::write_box;

    const VP9: &FourCc = b"vp09";
    let is_vp9 = entry == Some(VP9);
    if let Some(screen) = hdr.screen {
        if is_vp9 {
            write_box(out, SCREEN_VP9, |out| {
                out.extend_from_slice(&[0; FULL_BOX]);
                out.extend(screen.to_fixed_point());
            });
        } else {
            write_box(out, SCREEN, |out| out.extend(screen.to_bytes()));
        }
    }
    if let Some(content) = hdr.content {
        let (kind, version): (_, &[u8]) = if is_vp9 {
            (CONTENT_VP9, &[0; FULL_BOX])
        } else {
            (CONTENT, &[])
        };
        write_box(out, kind, |out| {
            out.extend_from_slice(version);
            out.extend(content.to_bytes());
        });
    }
}
